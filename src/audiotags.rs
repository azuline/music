//! The audiotags module abstracts over tag reading and writing for five different audio formats,
//! exposing a single standard interface for all audio files.
//!
//! The audiotags module also handles Music-specific tagging semantics, such as multi-valued tags,
//! normalization, artist formatting, and enum validation.
//!
//! Only the date types are ported so far.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use lofty::TextEncoding;
use lofty::config::{GlobalOptions, ParseOptions, ParsingMode, WriteOptions, apply_global_options};
use lofty::file::{AudioFile as _, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v1::GENRES as ID3V1_GENRES;
use lofty::id3::v2::{
    CommentFrame, ExtendedTextFrame, Frame, FrameId, Id3v2Tag, Id3v2Version, KeyValueFrame, TextInformationFrame,
    TimestampFrame,
};
use lofty::io::FileLike;
use lofty::mp4::{Atom, AtomData, AtomIdent, DataType, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::picture::{Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::TagExt;
use lofty::tag::items::Timestamp;
use log::debug;
use regex::Regex;

use crate::common::{Artist, ArtistMapping, normalize_unicode, parse_int, repr_str, strip, uniq};
use crate::genre_hierarchy::transitive_parent_genres;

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

pub const SUPPORTED_AUDIO_EXTENSIONS: [&str; 5] = [".mp3", ".m4a", ".ogg", ".opus", ".flac"];

pub const SUPPORTED_RELEASE_TYPES: [&str; 15] = [
    "album",
    "single",
    "ep",
    "compilation",
    "anthology",
    "soundtrack",
    "live",
    "remix",
    "djmix",
    "mixtape",
    "other",
    "bootleg",
    "loosetrack",
    "demo",
    "unknown",
];

/// Determine the release type of a release.
fn normalize_rtype(x: Option<&str>) -> String {
    let x = x.unwrap_or_default().to_lowercase();
    if SUPPORTED_RELEASE_TYPES.contains(&x.as_str()) {
        x
    } else {
        "unknown".to_owned()
    }
}

#[derive(Debug)]
pub enum AudioTagsError {
    UnsupportedFiletype(String),
    UnsupportedTagValueType(String),
    /// The file could not be written.
    Io(String),
}

impl fmt::Display for AudioTagsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFiletype(m) | Self::UnsupportedTagValueType(m) | Self::Io(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for AudioTagsError {}

type Result<T> = std::result::Result<T, AudioTagsError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTags {
    pub id: Option<String>,
    pub release_id: Option<String>,

    pub tracktitle: Option<String>,
    pub tracknumber: Option<String>,
    pub tracktotal: Option<i64>,
    pub discnumber: Option<String>,
    pub disctotal: Option<i64>,
    pub trackartists: ArtistMapping,

    pub releasetitle: Option<String>,
    pub releasetype: String,
    pub releasedate: Option<MusicDate>,
    pub originaldate: Option<MusicDate>,
    pub compositiondate: Option<MusicDateOrRange>,
    pub recordingdate: Option<MusicDateOrRange>,
    pub genre: Vec<String>,
    pub secondarygenre: Vec<String>,
    pub descriptor: Vec<String>,
    pub edition: Option<String>,
    pub label: Vec<String>,
    pub catalognumber: Option<String>,
    pub media: Option<String>,
    pub releaseartists: ArtistMapping,

    pub duration_sec: u64,
    pub path: PathBuf,
}

/// What the read cache remembers about an audio file so that a reflush can skip it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFileState {
    pub tags: AudioTags,
    /// Whether flushing the tags back unmodified would change the file, meaning that the file does
    /// not yet store its tags in the canonical format.
    pub needs_tag_flush: bool,
    pub has_embedded_art: bool,
}

/// A track as a flush left it on disk. The read cache is updated from it without reading the file
/// again.
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenTrack {
    pub path: PathBuf,
    /// The tags that the file now has.
    pub tags: AudioTags,
    /// The mtime that the file now has, in seconds since the Unix epoch.
    pub mtime: f64,
    pub has_embedded_art: bool,
}

fn mtime_of(metadata: &std::fs::Metadata) -> f64 {
    metadata.mtime() as f64 + 1e-9 * metadata.mtime_nsec() as f64
}

fn write_error(e: impl fmt::Display) -> AudioTagsError {
    AudioTagsError::Io(format!("Failed to write file: {e}"))
}

impl AudioTags {
    /// Read the tags of an audio file on disk.
    pub fn from_file(p: &Path) -> Result<AudioTags> {
        open_audio_file(p, true)?.read_tags(p)
    }

    /// Flush the current tags to the file on disk, and return the tags and the mtime that the file
    /// has afterwards, which is what a read of the file would now return. The file is left
    /// untouched, and keeps its mtime, if it already stores exactly these tags in the canonical
    /// format.
    ///
    /// `validate` can only be turned off by tests.
    pub fn flush(&mut self, write_parent_genres: bool, validate: bool) -> Result<WrittenTrack> {
        let mut m = open_audio_file(&self.path, false)?;
        let before = m.snapshot_tags();
        m.write_tags(self, write_parent_genres, validate)?;
        let mtime = if m.snapshot_tags() == before {
            debug!("No-Op: The tags of {} are already flushed.", self.path.display());
            let metadata = std::fs::metadata(&self.path).map_err(write_error)?;
            mtime_of(&metadata)
        } else {
            m.save(&self.path)?
        };
        Ok(WrittenTrack {
            path: self.path.clone(),
            tags: m.read_tags(&self.path)?,
            mtime,
            has_embedded_art: !m.embedded_arts().is_empty(),
        })
    }
}

/// Read an audio file's tags and whether a reflush has anything to do on the file.
pub fn read_audio_file_state(write_parent_genres: bool, p: &Path) -> Result<AudioFileState> {
    let mut m = open_audio_file(p, true)?;
    let tags = m.read_tags(p)?;
    let has_embedded_art = !m.embedded_arts().is_empty();
    // Replay the flush on the in-memory file and see if it changes anything.
    let before = m.snapshot_tags();
    // Replay on a copy, as writing may normalize the fields of the tags.
    let needs_tag_flush = match m.write_tags(&mut tags.clone(), write_parent_genres, true) {
        Ok(()) => m.snapshot_tags() != before,
        // The flush would fail. Leave the track reflushable so that the reflush reports the error.
        Err(AudioTagsError::UnsupportedTagValueType(_)) => true,
        Err(e) => return Err(e),
    };
    Ok(AudioFileState {
        tags,
        needs_tag_flush,
        has_embedded_art,
    })
}

/// Read the images embedded in an audio file. The front cover is returned first if the file marks
/// one; the other images follow in their on-disk order.
pub fn read_embedded_arts(p: &Path) -> Result<Vec<Vec<u8>>> {
    Ok(open_audio_file(p, false)?.embedded_arts())
}

/// Remove the embedded images whose bytes equal one of `arts` from an audio file. Other embedded
/// images are kept. Returns whether the file was modified.
pub fn remove_embedded_arts(p: &Path, arts: &[Vec<u8>]) -> Result<bool> {
    let mut m = open_audio_file(p, false)?;
    if !m.remove_embedded_arts(arts) {
        return Ok(false);
    }
    m.save(p)?;
    Ok(true)
}

static TAG_SPLITTER_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \\\\ | / |; ?| vs\. ").unwrap());

fn split_tag(t: Option<&str>) -> Vec<String> {
    match t {
        Some(t) if !t.is_empty() => TAG_SPLITTER_REGEX.split(t).map(str::to_owned).collect(),
        _ => vec![],
    }
}

const PARENT_GENRES_SEPARATOR: &str = r"\\PARENTS:\\";

fn split_genre_tag(t: Option<&str>) -> Vec<String> {
    split_tag(t.map(|t| t.split_once(PARENT_GENRES_SEPARATOR).map_or(t, |(genres, _)| genres)))
}

fn format_genre_tag(write_parent_genres: bool, t: &[String]) -> String {
    let genres = t.join(";");
    if !write_parent_genres {
        return genres;
    }
    let parent_genres: BTreeSet<&str> = t
        .iter()
        .flat_map(|g| transitive_parent_genres(g).unwrap_or_default())
        .copied()
        .filter(|parent| !t.iter().any(|g| g == parent))
        .collect();
    if parent_genres.is_empty() {
        return genres;
    }
    let parent_genres: Vec<&str> = parent_genres.into_iter().collect();
    format!("{genres}{PARENT_GENRES_SEPARATOR}{}", parent_genres.join(";"))
}

fn format_date_tag<D: fmt::Display>(d: Option<&D>) -> Option<String> {
    d.map(ToString::to_string)
}

/// Carry the `/total` suffix of an ID3 track or disc number frame over to a new number.
fn with_previous_total(number: Option<&str>, previous: Option<&str>) -> Option<String> {
    let number = number?;
    match previous.and_then(|p| p.split_once('/')) {
        Some((_, total)) if !number.is_empty() && !number.contains('/') => Some(format!("{number}/{total}")),
        _ => Some(number.to_owned()),
    }
}

/// The values of a tag, as the taggers before us wrote them.
#[derive(Debug, Default, Clone, Copy)]
pub struct ArtistTags<'a> {
    pub main: Option<&'a str>,
    pub remixer: Option<&'a str>,
    pub composer: Option<&'a str>,
    pub conductor: Option<&'a str>,
    pub producer: Option<&'a str>,
    pub dj: Option<&'a str>,
}

static PRODUCED_BY_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" ?produced by ").unwrap());
static REMIXED_BY_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" ?remixed by ").unwrap());
static FEAT_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s) ?feat. ").unwrap());
static PRES_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s) ?pres. ").unwrap());
static PERFORMED_BY_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" ?performed by ").unwrap());
static UNDER_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s) ?under. ").unwrap());

/// Parse the artists of every role out of the tags. The main tag may carry the other roles in the
/// format that `format_artist_string` writes.
pub fn parse_artist_string(tags: ArtistTags<'_>) -> ArtistMapping {
    fn split_once<'a>(regex: &Regex, marker: &str, x: &'a str) -> Option<(&'a str, &'a str)> {
        if !x.contains(marker) {
            return None;
        }
        let mut parts = regex.splitn(x, 2);
        Some((parts.next()?, parts.next()?))
    }

    let mut li_main = vec![];
    let mut li_conductor = split_tag(tags.conductor);
    let mut li_guests = vec![];
    let mut li_remixer = split_tag(tags.remixer);
    let mut li_composer = split_tag(tags.composer);
    let mut li_producer = split_tag(tags.producer);
    let mut li_dj = split_tag(tags.dj);
    let mut main = tags.main.unwrap_or_default();
    if let Some((rest, producer)) = split_once(&PRODUCED_BY_REGEX, "produced by ", main) {
        main = rest;
        li_producer.extend(split_tag(Some(producer)));
    }
    if let Some((rest, remixer)) = split_once(&REMIXED_BY_REGEX, "remixed by ", main) {
        main = rest;
        li_remixer.extend(split_tag(Some(remixer)));
    }
    if let Some((rest, guests)) = split_once(&FEAT_REGEX, "feat. ", main) {
        main = rest;
        li_guests.extend(split_tag(Some(guests)));
    }
    if let Some((dj, rest)) = split_once(&PRES_REGEX, "pres. ", main) {
        main = rest;
        li_dj.extend(split_tag(Some(dj)));
    }
    if let Some((composer, rest)) = split_once(&PERFORMED_BY_REGEX, "performed by ", main) {
        main = rest;
        li_composer.extend(split_tag(Some(composer)));
    }
    if let Some((rest, conductor)) = split_once(&UNDER_REGEX, "under. ", main) {
        main = rest;
        li_conductor.extend(split_tag(Some(conductor)));
    }
    li_main.extend(split_tag(Some(main)));

    let to_artists = |xs: Vec<String>| uniq(xs).into_iter().map(Artist::new).collect();
    ArtistMapping {
        main: to_artists(li_main),
        guest: to_artists(li_guests),
        remixer: to_artists(li_remixer),
        composer: to_artists(li_composer),
        conductor: to_artists(li_conductor),
        producer: to_artists(li_producer),
        djmixer: to_artists(li_dj),
    }
}

pub fn format_artist_string(mapping: &ArtistMapping) -> String {
    fn format_role(xs: &[Artist]) -> String {
        let names: Vec<&str> = xs.iter().filter(|x| !x.alias).map(|x| x.name.as_str()).collect();
        names.join(";")
    }

    let mut r = format_role(&mapping.main);
    if !mapping.composer.is_empty() {
        r = format!("{} performed by {r}", format_role(&mapping.composer));
    }
    if !mapping.djmixer.is_empty() {
        r = format!("{} pres. {r}", format_role(&mapping.djmixer));
    }
    if !mapping.conductor.is_empty() {
        r = format!("{r} under. {}", format_role(&mapping.conductor));
    }
    if !mapping.guest.is_empty() {
        r = format!("{r} feat. {}", format_role(&mapping.guest));
    }
    if !mapping.remixer.is_empty() {
        r = format!("{r} remixed by {}", format_role(&mapping.remixer));
    }
    if !mapping.producer.is_empty() {
        r = format!("{r} produced by {}", format_role(&mapping.producer));
    }
    r
}

/// Join the values of a tag the way that we read multi-valued tags: every value is one more
/// separated item. None if the tag stores nothing.
fn join_values(values: &[String], split: bool, first: bool) -> Option<String> {
    let values: Vec<String> = if split {
        values.iter().flat_map(|v| split_tag(Some(v))).collect()
    } else {
        values.to_vec()
    };
    let joined = if first {
        values.first()?.clone()
    } else {
        values.join(r" \\ ")
    };
    let normalized = normalize_unicode(&joined);
    (!normalized.is_empty()).then(|| normalized.into_owned())
}

/// Whether a tag value stores nothing, and so is equivalent to the tag being absent. Older versions
/// wrote the dates that were not set as the string `None`.
fn is_unset_tag_value(value: &[u8], is_date_tag: bool) -> bool {
    value.is_empty() || (is_date_tag && value == b"None")
}

/// Round to the nearest second, and a half to the even second, like Python does.
fn round_duration(d: Duration) -> u64 {
    let secs = d.as_secs();
    match d.subsec_nanos().cmp(&500_000_000) {
        Ordering::Less => secs,
        Ordering::Greater => secs + 1,
        Ordering::Equal => secs + secs % 2,
    }
}

// Lofty refuses to allocate more than 16 MiB for one item by default, which an embedded cover can
// exceed.
const ALLOCATION_LIMIT: usize = 1024 * 1024 * 1024;

enum AudioFile {
    Mp3(Box<MpegFile>),
    Mp4(Box<Mp4File>),
    Flac(Box<FlacFile>),
    Vorbis(Box<VorbisFile>),
    Opus(Box<OpusFile>),
}

fn open_audio_file(p: &Path, check_extension: bool) -> Result<AudioFile> {
    if check_extension {
        let suffix = p
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if !SUPPORTED_AUDIO_EXTENSIONS.contains(&suffix.as_str()) {
            return Err(AudioTagsError::UnsupportedFiletype(format!(
                "{suffix} not a supported filetype"
            )));
        }
    }
    // The options are per thread.
    apply_global_options(GlobalOptions::new().allocation_limit(ALLOCATION_LIMIT));
    fn open_error(e: impl fmt::Display) -> AudioTagsError {
        AudioTagsError::UnsupportedFiletype(format!("Failed to open file: {e}"))
    }
    let probe = Probe::new(HeaderReader::open(p).map_err(open_error)?)
        .guess_file_type()
        .map_err(open_error)?;
    // A file whose content does not identify it is read as what its extension says it is.
    let file_type = probe.file_type().or_else(|| FileType::from_path(p));
    let mut reader = probe.into_inner();
    reader.rewind().map_err(open_error)?;
    // A malformed frame that we do not manage must not fail the whole file.
    let options = ParseOptions::new().parsing_mode(ParsingMode::Relaxed);
    // Lofty otherwise splits a Vorbis `TRACKNUMBER=3/12` into a number and a total, and keeps the
    // last of several values of a key rather than all of them.
    let vorbis_options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .implicit_conversions(false);
    Ok(match file_type {
        Some(FileType::Mpeg) => {
            let mut m = MpegFile::read_from(&mut reader, options).map_err(open_error)?;
            id3_translate(&mut m);
            AudioFile::Mp3(Box::new(m))
        }
        Some(FileType::Mp4) => AudioFile::Mp4(Box::new(Mp4File::read_from(&mut reader, options).map_err(open_error)?)),
        Some(FileType::Flac) => AudioFile::Flac(Box::new(
            FlacFile::read_from(&mut reader, vorbis_options).map_err(open_error)?,
        )),
        Some(FileType::Vorbis) => AudioFile::Vorbis(Box::new(
            VorbisFile::read_from(&mut reader, vorbis_options).map_err(open_error)?,
        )),
        Some(FileType::Opus) => AudioFile::Opus(Box::new(
            OpusFile::read_from(&mut reader, vorbis_options).map_err(open_error)?,
        )),
        _ => {
            return Err(AudioTagsError::UnsupportedFiletype(format!(
                "{} is not a supported audio file",
                p.display()
            )));
        }
    })
}

/// The tags of an in-memory audio file as a value that compares equal to another snapshot only if
/// the two would be saved as the same tags. Embedded images are left out: we never modify them when
/// writing tags, and they are large.
///
/// Tags that only have empty values are left out too. We do not write them, but files that older
/// versions flushed have them, and stripping them is not worth rewriting those files for. They are
/// stripped whenever the file is rewritten for another change. The same goes for the date tags that
/// older versions wrote as the string `None` when the date was not set.
///
/// Vorbis comment keys are case-insensitive, so they are compared in lowercase. We write lowercase
/// keys, but changing the case of a key is not worth rewriting a file for either.
#[derive(Debug, PartialEq, Eq)]
enum TagSnapshot {
    Id3(Vec<(String, String)>),
    Mp4(Vec<(String, Vec<Mp4SnapshotValue>)>),
    Vorbis(Vec<(String, String)>),
}

impl AudioFile {
    fn vorbis_comments(&self) -> Option<&VorbisComments> {
        match self {
            AudioFile::Flac(m) => m.vorbis_comments(),
            AudioFile::Vorbis(m) => Some(m.vorbis_comments()),
            AudioFile::Opus(m) => Some(m.vorbis_comments()),
            AudioFile::Mp3(_) | AudioFile::Mp4(_) => None,
        }
    }

    fn duration(&self) -> Duration {
        match self {
            AudioFile::Mp3(m) => m.properties().duration(),
            AudioFile::Mp4(m) => m.properties().duration(),
            AudioFile::Flac(m) => m.properties().duration(),
            AudioFile::Vorbis(m) => m.properties().duration(),
            AudioFile::Opus(m) => m.properties().duration(),
        }
    }

    fn read_tags(&self, p: &Path) -> Result<AudioTags> {
        let duration_sec = round_duration(self.duration());
        let path = p.to_owned();
        Ok(match self {
            AudioFile::Mp3(m) => {
                let t = m.id3v2();
                let get = |keys: &[&str]| id3_get_tag(t, keys, false, false);
                let get_split = |keys: &[&str]| id3_get_tag(t, keys, true, false);
                let get_first = |keys: &[&str]| id3_get_tag(t, keys, false, true);
                // ID3 returns trackno/discno tags as no/total. We have to parse.
                let split_total = |x: Option<String>| match x {
                    Some(x) => match x.split_once('/') {
                        Some((number, total)) => (Some(number.to_owned()), parse_int(total)),
                        None => (Some(x), None),
                    },
                    None => (None, None),
                };
                let (tracknumber, tracktotal) = split_total(get(&["TRCK"]));
                let (discnumber, disctotal) = split_total(get(&["TPOS"]));
                AudioTags {
                    id: get_first(&["TXXX:ROSEID"]),
                    release_id: get_first(&["TXXX:ROSERELEASEID"]),
                    tracktitle: get(&["TIT2"]),
                    releasedate: get(&["TDRC"]).and_then(|x| MusicDate::parse(&x)),
                    originaldate: get(&["TDOR"]).and_then(|x| MusicDate::parse(&x)),
                    compositiondate: get_first(&["TXXX:COMPOSITIONDATE"]).and_then(|x| MusicDateRange::parse(&x)),
                    recordingdate: get_first(&["TXXX:RECORDINGDATE"]).and_then(|x| MusicDateRange::parse(&x)),
                    tracknumber,
                    tracktotal,
                    discnumber,
                    disctotal,
                    releasetitle: get(&["TALB"]),
                    genre: split_genre_tag(get_split(&["TCON"]).as_deref()),
                    secondarygenre: split_genre_tag(get_split(&["TXXX:SECONDARYGENRE"]).as_deref()),
                    descriptor: split_tag(get_split(&["TXXX:DESCRIPTOR"]).as_deref()),
                    label: split_tag(get_split(&["TPUB"]).as_deref()),
                    catalognumber: get_first(&["TXXX:CATALOGNUMBER"]),
                    media: get(&["TMED"]),
                    edition: get_first(&["TXXX:EDITION"]),
                    releasetype: normalize_rtype(
                        get_first(&["TXXX:RELEASETYPE", "TXXX:MusicBrainz Album Type"]).as_deref(),
                    ),
                    releaseartists: parse_artist_string(ArtistTags {
                        main: get_split(&["TPE2"]).as_deref(),
                        ..Default::default()
                    }),
                    trackartists: parse_artist_string(ArtistTags {
                        main: get_split(&["TPE1"]).as_deref(),
                        remixer: get_split(&["TPE4"]).as_deref(),
                        composer: get_split(&["TCOM"]).as_deref(),
                        conductor: get_split(&["TPE3"]).as_deref(),
                        producer: id3_get_paired_frame(t, "producer").as_deref(),
                        dj: id3_get_paired_frame(t, "DJ-mix").as_deref(),
                    }),
                    duration_sec,
                    path,
                }
            }
            AudioFile::Mp4(m) => {
                let t = m.ilst();
                let get = |keys: &[&AtomIdent<'_>]| mp4_get_tag(t, keys, false, false);
                let get_split = |keys: &[&AtomIdent<'_>]| mp4_get_tag(t, keys, true, false);
                let get_first = |keys: &[&AtomIdent<'_>]| mp4_get_tag(t, keys, false, true);
                // A missing number reads as the string `None`, as it always has.
                let number = |pair: Option<(u16, u16)>| Some(pair.map_or("None".to_owned(), |(n, _)| n.to_string()));
                let track = mp4_get_pair(t, &mp4::TRKN);
                let disc = mp4_get_pair(t, &mp4::DISK);
                AudioTags {
                    id: get(&[&mp4::ID]),
                    release_id: get(&[&mp4::RELEASEID]),
                    tracktitle: get(&[&mp4::TITLE]),
                    releasedate: get(&[&mp4::DATE]).and_then(|x| MusicDate::parse(&x)),
                    originaldate: get(&[&mp4::ORIGINALDATE, &mp4::ITUNES_ORIGINALDATE, &mp4::ITUNES_ORIGINALYEAR])
                        .and_then(|x| MusicDate::parse(&x)),
                    compositiondate: get(&[&mp4::COMPOSITIONDATE]).and_then(|x| MusicDateRange::parse(&x)),
                    recordingdate: get(&[&mp4::RECORDINGDATE]).and_then(|x| MusicDateRange::parse(&x)),
                    tracknumber: number(track),
                    tracktotal: track.map(|(_, total)| i64::from(total)),
                    discnumber: number(disc),
                    disctotal: disc.map(|(_, total)| i64::from(total)),
                    releasetitle: get(&[&mp4::ALBUM]),
                    genre: split_genre_tag(get_split(&[&mp4::GENRE]).as_deref()),
                    secondarygenre: split_genre_tag(get_split(&[&mp4::SECONDARYGENRE]).as_deref()),
                    descriptor: split_tag(get_split(&[&mp4::DESCRIPTOR]).as_deref()),
                    label: split_tag(get_split(&[&mp4::LABEL]).as_deref()),
                    catalognumber: get(&[&mp4::CATALOGNUMBER]),
                    media: get(&[&mp4::MEDIA]),
                    edition: get(&[&mp4::EDITION]),
                    releasetype: normalize_rtype(
                        get_first(&[&mp4::RELEASETYPE, &mp4::MUSICBRAINZ_ALBUM_TYPE]).as_deref(),
                    ),
                    releaseartists: parse_artist_string(ArtistTags {
                        main: get_split(&[&mp4::ALBUMARTIST]).as_deref(),
                        ..Default::default()
                    }),
                    trackartists: parse_artist_string(ArtistTags {
                        main: get_split(&[&mp4::ARTIST]).as_deref(),
                        remixer: get_split(&[&mp4::REMIXER]).as_deref(),
                        producer: get_split(&[&mp4::PRODUCER]).as_deref(),
                        composer: get_split(&[&mp4::COMPOSER]).as_deref(),
                        conductor: get_split(&[&mp4::CONDUCTOR]).as_deref(),
                        dj: get_split(&[&mp4::DJMIXER]).as_deref(),
                    }),
                    duration_sec,
                    path,
                }
            }
            AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => {
                let t = self.vorbis_comments();
                let get = |keys: &[&str]| vorbis_get_tag(t, keys, false, false);
                let get_split = |keys: &[&str]| vorbis_get_tag(t, keys, true, false);
                let get_first = |keys: &[&str]| vorbis_get_tag(t, keys, false, true);
                AudioTags {
                    id: get(&["roseid"]),
                    release_id: get(&["rosereleaseid"]),
                    tracktitle: get(&["title"]),
                    releasedate: get(&["date", "year"]).and_then(|x| MusicDate::parse(&x)),
                    originaldate: get(&["originaldate", "originalyear"]).and_then(|x| MusicDate::parse(&x)),
                    compositiondate: get(&["compositiondate"]).and_then(|x| MusicDateRange::parse(&x)),
                    recordingdate: get(&["recordingdate"]).and_then(|x| MusicDateRange::parse(&x)),
                    tracknumber: get_first(&["tracknumber"]),
                    tracktotal: get_first(&["tracktotal"]).and_then(|x| parse_int(&x)),
                    discnumber: get_first(&["discnumber"]),
                    disctotal: get_first(&["disctotal"]).and_then(|x| parse_int(&x)),
                    releasetitle: get(&["album"]),
                    genre: split_genre_tag(get_split(&["genre"]).as_deref()),
                    secondarygenre: split_genre_tag(get_split(&["secondarygenre"]).as_deref()),
                    descriptor: split_tag(get_split(&["descriptor"]).as_deref()),
                    label: split_tag(get_split(&["label", "organization", "recordlabel"]).as_deref()),
                    catalognumber: get(&["catalognumber"]),
                    media: get(&["media"]),
                    edition: get(&["edition"]),
                    releasetype: normalize_rtype(get_first(&["releasetype"]).as_deref()),
                    releaseartists: parse_artist_string(ArtistTags {
                        main: get_split(&["albumartist"]).as_deref(),
                        ..Default::default()
                    }),
                    trackartists: parse_artist_string(ArtistTags {
                        main: get_split(&["artist"]).as_deref(),
                        remixer: get_split(&["remixer"]).as_deref(),
                        producer: get_split(&["producer"]).as_deref(),
                        composer: get_split(&["composer"]).as_deref(),
                        conductor: get_split(&["conductor"]).as_deref(),
                        dj: get_split(&["djmixer"]).as_deref(),
                    }),
                    duration_sec,
                    path,
                }
            }
        })
    }

    fn snapshot_tags(&self) -> Option<TagSnapshot> {
        match self {
            AudioFile::Mp3(m) => m.id3v2().map(id3_snapshot),
            AudioFile::Mp4(m) => m.ilst().map(mp4_snapshot),
            AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => {
                self.vorbis_comments().map(vorbis_snapshot)
            }
        }
    }

    /// Set the tags on the in-memory file, without saving it.
    ///
    /// The recording date is only written when it differs from the date that the file's tag reads
    /// as. Other taggers write this tag too, in formats that we read leniently or not at all, and
    /// the tag is left as they wrote it until the recording date is set to another date.
    fn write_tags(&mut self, tags: &mut AudioTags, write_parent_genres: bool, validate: bool) -> Result<()> {
        tags.releasetype = tags.releasetype.to_lowercase();
        if tags.releasetype.is_empty() {
            tags.releasetype = "unknown".to_owned();
        }
        if validate && !SUPPORTED_RELEASE_TYPES.contains(&tags.releasetype.as_str()) {
            return Err(AudioTagsError::UnsupportedTagValueType(format!(
                "Release type {} is not a supported release type.\nSupported release types: {}",
                tags.releasetype,
                SUPPORTED_RELEASE_TYPES.join(", ")
            )));
        }

        let releasedate = format_date_tag(tags.releasedate.as_ref());
        let originaldate = format_date_tag(tags.originaldate.as_ref());
        let compositiondate = format_date_tag(tags.compositiondate.as_ref());
        let recordingdate = format_date_tag(tags.recordingdate.as_ref());
        let recordingdate_changed =
            |previous: Option<String>| previous.and_then(|x| MusicDateRange::parse(&x)) != tags.recordingdate;
        let genre = format_genre_tag(write_parent_genres, &tags.genre);
        let secondarygenre = format_genre_tag(write_parent_genres, &tags.secondarygenre);
        let descriptor = tags.descriptor.join(";");
        let label = tags.label.join(";");
        let releaseartists = format_artist_string(&tags.releaseartists);
        let trackartists = format_artist_string(&tags.trackartists);

        match self {
            AudioFile::Mp3(m) => {
                if m.id3v2().is_none() {
                    m.set_id3v2(Id3v2Tag::new());
                }
                let t = m.id3v2_mut().expect("the tag was just created");
                // ID3 stores the totals in the same frames as the numbers. Like for MP4, we preserve
                // the previous tracktotal/disctotal, as Music does not care about those values.
                let previous = |t: &Id3v2Tag, key: &str| id3_get_tag(Some(t), &[key], false, false);
                let tracknumber = with_previous_total(tags.tracknumber.as_deref(), previous(t, "TRCK").as_deref());
                let discnumber = with_previous_total(tags.discnumber.as_deref(), previous(t, "TPOS").as_deref());

                id3_write_tag_with_description(t, "ROSEID", tags.id.as_deref());
                id3_write_tag_with_description(t, "ROSERELEASEID", tags.release_id.as_deref());
                id3_write_standard_tag(t, "TIT2", tags.tracktitle.as_deref());
                id3_write_date_tag(t, "TDRC", tags.releasedate.as_ref());
                id3_write_date_tag(t, "TDOR", tags.originaldate.as_ref());
                id3_write_tag_with_description(t, "COMPOSITIONDATE", compositiondate.as_deref());
                if recordingdate_changed(id3_get_tag(Some(t), &["TXXX:RECORDINGDATE"], false, true)) {
                    id3_write_tag_with_description(t, "RECORDINGDATE", recordingdate.as_deref());
                }
                // The other tags that the dates are read from were already folded into these two
                // when the file was opened, so they cannot bring a cleared date back.
                id3_write_standard_tag(t, "TRCK", tracknumber.as_deref());
                id3_write_standard_tag(t, "TPOS", discnumber.as_deref());
                id3_write_standard_tag(t, "TALB", tags.releasetitle.as_deref());
                id3_write_standard_tag(t, "TCON", Some(&genre));
                id3_write_tag_with_description(t, "SECONDARYGENRE", Some(&secondarygenre));
                id3_write_tag_with_description(t, "DESCRIPTOR", Some(&descriptor));
                id3_write_standard_tag(t, "TPUB", Some(&label));
                id3_write_tag_with_description(t, "CATALOGNUMBER", tags.catalognumber.as_deref());
                id3_write_standard_tag(t, "TMED", tags.media.as_deref());
                id3_write_tag_with_description(t, "EDITION", tags.edition.as_deref());
                id3_write_tag_with_description(t, "RELEASETYPE", Some(&tags.releasetype));
                id3_write_standard_tag(t, "TPE2", Some(&releaseartists));
                id3_write_standard_tag(t, "TPE1", Some(&trackartists));
                // Wipe the alt. role artist tags, since we encode the full artist into the main tag.
                // The paired text frames represent additional artist roles too.
                for key in ["TPE4", "TCOM", "TPE3", "TIPL", "IPLS"] {
                    id3_write_standard_tag(t, key, None);
                }
            }
            AudioFile::Mp4(m) => {
                if m.ilst().is_none() {
                    m.set_ilst(Ilst::new());
                }
                let t = m.ilst_mut().expect("the tag was just created");
                mp4_write_tag(t, &mp4::ID, tags.id.as_deref());
                mp4_write_tag(t, &mp4::RELEASEID, tags.release_id.as_deref());
                mp4_write_tag(t, &mp4::TITLE, tags.tracktitle.as_deref());
                mp4_write_tag(t, &mp4::DATE, releasedate.as_deref());
                mp4_write_tag(t, &mp4::ORIGINALDATE, originaldate.as_deref());
                mp4_write_tag(t, &mp4::COMPOSITIONDATE, compositiondate.as_deref());
                if recordingdate_changed(mp4_get_tag(Some(t), &[&mp4::RECORDINGDATE], false, false)) {
                    mp4_write_tag(t, &mp4::RECORDINGDATE, recordingdate.as_deref());
                }
                if tags.originaldate.is_none() {
                    // We also read the original date from these tags. Without a date tag to shadow
                    // them, they would bring a cleared date back.
                    mp4_write_tag(t, &mp4::ITUNES_ORIGINALDATE, None);
                    mp4_write_tag(t, &mp4::ITUNES_ORIGINALYEAR, None);
                }
                mp4_write_tag(t, &mp4::ALBUM, tags.releasetitle.as_deref());
                mp4_write_tag(t, &mp4::GENRE, Some(&genre));
                mp4_write_tag(t, &mp4::SECONDARYGENRE, Some(&secondarygenre));
                mp4_write_tag(t, &mp4::DESCRIPTOR, Some(&descriptor));
                mp4_write_tag(t, &mp4::LABEL, Some(&label));
                mp4_write_tag(t, &mp4::CATALOGNUMBER, tags.catalognumber.as_deref());
                mp4_write_tag(t, &mp4::MEDIA, tags.media.as_deref());
                mp4_write_tag(t, &mp4::EDITION, tags.edition.as_deref());
                mp4_write_tag(t, &mp4::RELEASETYPE, Some(&tags.releasetype));
                mp4_write_tag(t, &mp4::ALBUMARTIST, Some(&releaseartists));
                mp4_write_tag(t, &mp4::ARTIST, Some(&trackartists));
                // Wipe the alt. role artist tags, since we encode the full artist into the main tag.
                for key in [
                    &mp4::REMIXER,
                    &mp4::PRODUCER,
                    &mp4::COMPOSER,
                    &mp4::CONDUCTOR,
                    &mp4::DJMIXER,
                ] {
                    mp4_write_tag(t, key, None);
                }

                // The track and disc numbers in MP4 are pairs of a number and a total. We preserve
                // the previous tracktotal/disctotal (as Music does not care about those values), and
                // then attempt to write our own tracknumber and discnumber.
                let prev_tracktotal = mp4_get_pair(Some(t), &mp4::TRKN).map_or(1, |(_, total)| total);
                let prev_disctotal = mp4_get_pair(Some(t), &mp4::DISK).map_or(1, |(_, total)| total);
                // Not sure why they can be a None string, but whatever...
                if tags.tracknumber.as_deref() == Some("None") {
                    tags.tracknumber = None;
                }
                if tags.discnumber.as_deref() == Some("None") {
                    tags.discnumber = None;
                }
                let number = |x: &Option<String>| match x.as_deref() {
                    None | Some("") => Some(0),
                    Some(x) => parse_int(x).and_then(|x| u16::try_from(x).ok()),
                };
                let (Some(tracknumber), Some(discnumber)) = (number(&tags.tracknumber), number(&tags.discnumber))
                else {
                    let repr = |x: &Option<String>| x.as_deref().map_or("None".to_owned(), repr_str);
                    return Err(AudioTagsError::UnsupportedTagValueType(format!(
                        "Could not write m4a trackno/discno tags: must be integers. \
                         Got: self.tracknumber={} / self.discnumber={}",
                        repr(&tags.tracknumber),
                        repr(&tags.discnumber)
                    )));
                };
                mp4_write_pair(t, &mp4::TRKN, tracknumber, prev_tracktotal);
                mp4_write_pair(t, &mp4::DISK, discnumber, prev_disctotal);
            }
            AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => {
                let t = match self {
                    AudioFile::Flac(m) => {
                        if m.vorbis_comments().is_none() {
                            m.set_vorbis_comments(VorbisComments::new());
                        }
                        m.vorbis_comments_mut().expect("the tag was just created")
                    }
                    AudioFile::Vorbis(m) => m.vorbis_comments_mut(),
                    AudioFile::Opus(m) => m.vorbis_comments_mut(),
                    AudioFile::Mp3(_) | AudioFile::Mp4(_) => unreachable!(),
                };
                vorbis_write_tag(t, "roseid", tags.id.as_deref());
                vorbis_write_tag(t, "rosereleaseid", tags.release_id.as_deref());
                vorbis_write_tag(t, "title", tags.tracktitle.as_deref());
                vorbis_write_tag(t, "date", releasedate.as_deref());
                vorbis_write_tag(t, "originaldate", originaldate.as_deref());
                vorbis_write_tag(t, "compositiondate", compositiondate.as_deref());
                if recordingdate_changed(vorbis_get_tag(Some(t), &["recordingdate"], false, false)) {
                    vorbis_write_tag(t, "recordingdate", recordingdate.as_deref());
                }
                // We also read the dates from these tags. Without a date tag to shadow them, they
                // would bring a cleared date back.
                if tags.releasedate.is_none() {
                    vorbis_write_tag(t, "year", None);
                }
                if tags.originaldate.is_none() {
                    vorbis_write_tag(t, "originalyear", None);
                }
                vorbis_write_tag(t, "tracknumber", tags.tracknumber.as_deref());
                vorbis_write_tag(t, "discnumber", tags.discnumber.as_deref());
                vorbis_write_tag(t, "album", tags.releasetitle.as_deref());
                vorbis_write_tag(t, "genre", Some(&genre));
                vorbis_write_tag(t, "secondarygenre", Some(&secondarygenre));
                vorbis_write_tag(t, "descriptor", Some(&descriptor));
                vorbis_write_tag(t, "label", Some(&label));
                if tags.label.is_empty() {
                    // We also read the label from these tags. Without a label tag to shadow them,
                    // they would bring a cleared label back.
                    vorbis_write_tag(t, "organization", None);
                    vorbis_write_tag(t, "recordlabel", None);
                }
                vorbis_write_tag(t, "catalognumber", tags.catalognumber.as_deref());
                vorbis_write_tag(t, "media", tags.media.as_deref());
                vorbis_write_tag(t, "edition", tags.edition.as_deref());
                vorbis_write_tag(t, "releasetype", Some(&tags.releasetype));
                vorbis_write_tag(t, "albumartist", Some(&releaseartists));
                vorbis_write_tag(t, "artist", Some(&trackartists));
                // Wipe the alt. role artist tags, since we encode the full artist into the main tag.
                for key in ["remixer", "producer", "composer", "conductor", "djmixer"] {
                    vorbis_write_tag(t, key, None);
                }
            }
        }
        Ok(())
    }

    /// Write the tags into the file, and return the mtime that the file has afterwards.
    ///
    /// The tags are at the start of a FLAC and of an MP3 file, in front of the audio. A write that
    /// changes their size therefore moves all of the audio. To avoid that, the tags are followed
    /// by padding, which a write grows and shrinks so that the tags keep their size, and then only
    /// the bytes of the tags are written. Only if the padding is used up is the whole file
    /// written, with new padding. An M4A file is written in the same way.
    fn save(&mut self, p: &Path) -> Result<f64> {
        let mut file = File::options().read(true).write(true).open(p).map_err(write_error)?;
        let options = WriteOptions::default();
        match self {
            AudioFile::Mp3(m) => {
                id3_sync_v1(m);
                if !mp3_save_in_place(m, &file)? {
                    debug!("Rewriting {}: its tags outgrew their padding", p.display());
                    m.save_to(&mut file, options.preferred_padding(PADDING_SIZE))
                        .map_err(write_error)?;
                }
            }
            AudioFile::Mp4(m) => {
                if !mp4_save_in_place(m, &file)? {
                    debug!("Rewriting {}: its tags outgrew their padding", p.display());
                    mp4_save_with_padding(m, &mut file)?;
                }
            }
            AudioFile::Flac(m) => {
                // Lofty fails to save a FLAC file that has an ID3v2 tag in front of it. Without the
                // tag in memory, it saves the file and leaves the tag in front of it.
                m.remove_id3v2();
                flac_save(m, &mut file, p)?;
            }
            AudioFile::Vorbis(m) => m.save_to(&mut file, options).map_err(write_error)?,
            AudioFile::Opus(m) => m.save_to(&mut file, options).map_err(write_error)?,
        }
        Ok(mtime_of(&file.metadata().map_err(write_error)?))
    }

    fn pictures(&self) -> Vec<&Picture> {
        match self {
            AudioFile::Mp3(m) => m
                .id3v2()
                .into_iter()
                .flatten()
                .filter_map(|frame| match frame {
                    Frame::Picture(frame) => Some(&*frame.picture),
                    _ => None,
                })
                .collect(),
            AudioFile::Mp4(m) => m.ilst().and_then(Ilst::pictures).into_iter().flatten().collect(),
            AudioFile::Flac(m) => m.pictures().iter().map(|(picture, _)| picture).collect(),
            AudioFile::Vorbis(m) => m
                .vorbis_comments()
                .pictures()
                .iter()
                .map(|(picture, _)| picture)
                .collect(),
            AudioFile::Opus(m) => m
                .vorbis_comments()
                .pictures()
                .iter()
                .map(|(picture, _)| picture)
                .collect(),
        }
    }

    fn embedded_arts(&self) -> Vec<Vec<u8>> {
        let mut pictures = self.pictures();
        // MP4 has no picture types: its images keep their order. The sort is stable, so the other
        // images keep their on-disk order.
        if !matches!(self, AudioFile::Mp4(_)) {
            pictures.sort_by_key(|picture| picture.pic_type() != PictureType::CoverFront);
        }
        pictures.into_iter().map(|picture| picture.data().to_vec()).collect()
    }

    /// Remove the images whose bytes equal one of `arts` from the in-memory file. Returns whether
    /// there were any.
    fn remove_embedded_arts(&mut self, arts: &[Vec<u8>]) -> bool {
        let keep = |picture: &Picture| !arts.iter().any(|art| art == picture.data());
        let previous = self.pictures().len();
        match self {
            AudioFile::Mp3(m) => {
                if let Some(t) = m.id3v2_mut() {
                    t.retain(|frame| match frame {
                        Frame::Picture(frame) => keep(&frame.picture),
                        _ => true,
                    });
                }
            }
            AudioFile::Mp4(m) => {
                if let Some(t) = m.ilst_mut()
                    && let Some(atom) = t.remove(&mp4::COVR).last()
                {
                    let data = atom
                        .into_data()
                        .filter(|data| match data {
                            AtomData::Picture(picture) => keep(picture),
                            _ => true,
                        })
                        .collect();
                    if let Some(atom) = Atom::from_collection(mp4::COVR, data) {
                        t.insert(atom);
                    }
                }
            }
            AudioFile::Flac(m) => retain_pictures(&mut **m, keep),
            AudioFile::Vorbis(m) => retain_pictures(m.vorbis_comments_mut(), keep),
            AudioFile::Opus(m) => retain_pictures(m.vorbis_comments_mut(), keep),
        }
        self.pictures().len() != previous
    }
}

/// The size of the first read of a file. The tags of most files fit into it, so that they are
/// parsed from memory.
const HEADER_SIZE: usize = 128 * 1024;
const WINDOW_SIZE: usize = 16 * 1024;

/// A file that is read through two buffers: one that holds the start of the file, where the tags
/// usually are, and one that holds the last region that was read outside of it. Reading the tags
/// seeks back and forth over a few small regions, which a `BufReader` would read again after each
/// seek.
struct HeaderReader {
    file: File,
    len: u64,
    pos: u64,
    header: Vec<u8>,
    window: Vec<u8>,
    window_start: u64,
}

impl HeaderReader {
    fn open(p: &Path) -> io::Result<HeaderReader> {
        let file = File::open(p)?;
        let len = file.metadata()?.len();
        let mut header = vec![0; HEADER_SIZE.min(len as usize)];
        file.read_exact_at(&mut header, 0)?;
        Ok(HeaderReader {
            file,
            len,
            pos: 0,
            header,
            window: vec![],
            window_start: 0,
        })
    }
}

impl Read for HeaderReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let in_window = self.pos >= self.window_start && self.pos < self.window_start + self.window.len() as u64;
        let (source, start) = if self.pos < self.header.len() as u64 {
            (&self.header, 0)
        } else if in_window {
            (&self.window, self.window_start)
        } else if buf.len() >= WINDOW_SIZE {
            // A large read gains nothing from the buffer.
            let n = self.file.read_at(buf, self.pos)?;
            self.pos += n as u64;
            return Ok(n);
        } else {
            self.window.resize(WINDOW_SIZE.min((self.len - self.pos) as usize), 0);
            self.window_start = self.pos;
            if let Err(e) = self.file.read_exact_at(&mut self.window, self.pos) {
                self.window.clear();
                return Err(e);
            }
            (&self.window, self.window_start)
        };
        let offset = (self.pos - start) as usize;
        let n = buf.len().min(source.len() - offset);
        buf[..n].copy_from_slice(&source[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HeaderReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let (base, offset) = match pos {
            SeekFrom::Start(offset) => {
                self.pos = offset;
                return Ok(offset);
            }
            SeekFrom::End(offset) => (self.len, offset),
            SeekFrom::Current(offset) => (self.pos, offset),
        };
        self.pos = base
            .checked_add_signed(offset)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start of the file"))?;
        Ok(self.pos)
    }
}

/// The padding that a file gets when the whole file has to be written, so that the next writes
/// fit in place.
const PADDING_SIZE: u32 = 8192;

/// Write `new` over `old`, which is what the file holds at `offset`. Only the bytes between the
/// first and the last difference are written.
fn write_changed(file: &File, offset: u64, old: &[u8], new: &[u8]) -> Result<()> {
    debug_assert_eq!(old.len(), new.len());
    let Some(start) = old.iter().zip(new).position(|(a, b)| a != b) else {
        return Ok(());
    };
    let end = old.len()
        - old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
    file.write_all_at(&new[start..end], offset + start as u64)
        .map_err(write_error)
}

fn read_range(file: &File, offset: u64, len: u64) -> io::Result<Vec<u8>> {
    let len = usize::try_from(len).map_err(io::Error::other)?;
    let mut buf = vec![0; len];
    file.read_exact_at(&mut buf, offset)?;
    Ok(buf)
}

fn synchsafe_decode(x: &[u8]) -> u64 {
    x.iter().fold(0, |acc, b| (acc << 7) | u64::from(b & 0x7F))
}

/// The size of the ID3v2 tag at `offset`, or 0 if there is none.
fn id3v2_size_at(file: &File, offset: u64) -> io::Result<u64> {
    let mut header = [0; 10];
    if file.read_exact_at(&mut header, offset).is_err() || &header[..3] != b"ID3" {
        return Ok(0);
    }
    let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
    Ok(10 + synchsafe_decode(&header[6..10]) + footer)
}

const FLAC_BLOCK_PADDING: u8 = 1;
const FLAC_BLOCK_MAX_SIZE: usize = 0xFF_FFFF;

/// The end of the metadata blocks of a FLAC file, which is where its audio starts.
fn flac_metadata_end(file: &File) -> io::Result<u64> {
    let mut pos = id3v2_size_at(file, 0)?;
    let mut marker = [0; 4];
    file.read_exact_at(&mut marker, pos)?;
    if &marker != b"fLaC" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "missing fLaC marker"));
    }
    pos += 4;
    loop {
        let mut header = [0; 4];
        file.read_exact_at(&mut header, pos)?;
        pos += 4 + u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        if header[0] & 0x80 != 0 {
            return Ok(pos);
        }
    }
}

/// Lay out the metadata of a FLAC file, as Lofty wrote it, so that it is `target_len` bytes: drop
/// its padding blocks and end it with one of the size that is left. Returns None if the metadata
/// does not fit.
fn flac_fit_metadata(metadata: &[u8], target_len: Option<usize>) -> Option<Vec<u8>> {
    // An ID3 tag in front of the marker stays as it is.
    let id3_len = match metadata.get(..10) {
        Some(header) if &header[..3] == b"ID3" => {
            let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
            10 + synchsafe_decode(&header[6..10]) as usize + footer
        }
        _ => 0,
    };
    if metadata.get(id3_len..id3_len + 4)? != b"fLaC" {
        return None;
    }
    let marker = id3_len + 4;
    let mut out = metadata[..marker].to_vec();
    let mut pos = marker;
    let mut last_header = None;
    loop {
        let header = metadata.get(pos..pos + 4)?;
        let size = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
        let block = metadata.get(pos..pos + 4 + size)?;
        if header[0] & 0x7F != FLAC_BLOCK_PADDING {
            last_header = Some(out.len());
            out.extend_from_slice(block);
            // Whether the block is the last one is decided below.
            out[last_header?] &= 0x7F;
        }
        pos += 4 + size;
        if header[0] & 0x80 != 0 {
            break;
        }
    }
    let padding = match target_len {
        None => Some(PADDING_SIZE as usize),
        Some(target_len) if target_len == out.len() => None,
        Some(target_len) => Some(target_len.checked_sub(out.len())?.checked_sub(4)?),
    };
    match padding {
        None => out[last_header?] |= 0x80,
        Some(padding) if padding <= FLAC_BLOCK_MAX_SIZE => {
            out.push(0x80 | FLAC_BLOCK_PADDING);
            out.extend_from_slice(&(padding as u32).to_be_bytes()[1..]);
            out.resize(out.len() + padding, 0);
        }
        Some(_) => return None,
    }
    Some(out)
}

fn flac_save(m: &FlacFile, file: &mut File, p: &Path) -> Result<()> {
    let old = flac_metadata_end(file)
        .and_then(|end| read_range(file, 0, end))
        .map_err(write_error)?;
    // Lofty writes the metadata blocks into a copy of them, which we then lay out ourselves.
    let mut metadata = Cursor::new(old.clone());
    m.save_to(&mut metadata, WriteOptions::default()).map_err(write_error)?;
    let metadata = metadata.into_inner();
    if let Some(new) = flac_fit_metadata(&metadata, Some(old.len())) {
        return write_changed(file, 0, &old, &new);
    }
    debug!("Rewriting {}: its tags outgrew their padding", p.display());
    let new = flac_fit_metadata(&metadata, None).ok_or_else(|| write_error("malformed FLAC metadata"))?;
    file.splice(0..old.len() as u64, &new).map_err(write_error)
}

/// Write the ID3 tags of an MP3 file into the space that the tags of the file take up. Returns
/// false if they do not fit, or if the file has a layout that we leave to Lofty.
fn mp3_save_in_place(m: &MpegFile, file: &File) -> Result<bool> {
    let Some(tag) = m.id3v2() else { return Ok(false) };
    let flags = tag.flags();
    if m.ape().is_some() || flags.footer || flags.crc || flags.restrictions.is_some() {
        return Ok(false);
    }
    let mut header = [0; 10];
    if file.read_exact_at(&mut header, 0).is_err() || &header[..3] != b"ID3" || header[5] & 0x50 != 0 {
        return Ok(false);
    }
    let old_len = 10 + synchsafe_decode(&header[6..10]);
    let mut new = vec![];
    tag.dump_to(&mut new, WriteOptions::default().preferred_padding(0))
        .map_err(write_error)?;
    // Lofty writes nothing for a tag without frames, and removes the tag from the file.
    if new.is_empty() || new.len() as u64 > old_len {
        return Ok(false);
    }
    let file_len = file.metadata().map_err(write_error)?.len();
    let v1 = match m.id3v1() {
        None => None,
        Some(v1) => {
            // The ID3v1 tag is the last 128 bytes of the file.
            let Some(offset) = file_len.checked_sub(128).filter(|offset| *offset >= old_len) else {
                return Ok(false);
            };
            let old = read_range(file, offset, 128).map_err(write_error)?;
            let mut new = vec![];
            v1.dump_to(&mut new, WriteOptions::default()).map_err(write_error)?;
            if &old[..3] != b"TAG" || new.len() != 128 {
                return Ok(false);
            }
            Some((offset, old, new))
        }
    };
    // The rest of the space is padding, which the size of the tag includes.
    new.resize(old_len as usize, 0);
    let size = old_len - 10;
    for (i, byte) in new[6..10].iter_mut().enumerate() {
        *byte = ((size >> (7 * (3 - i))) & 0x7F) as u8;
    }
    let old = read_range(file, 0, old_len).map_err(write_error)?;
    write_changed(file, 0, &old, &new)?;
    if let Some((offset, old, new)) = v1 {
        write_changed(file, offset, &old, &new)?;
    }
    Ok(true)
}

const MP4_ATOM_HEADER_SIZE: u64 = 8;

/// The children of an MP4 atom whose data is `data`: their names, and their ranges in `data`.
/// Returns None if the atoms are malformed.
fn mp4_children(data: &[u8]) -> Option<Vec<([u8; 4], std::ops::Range<usize>)>> {
    let mut children = vec![];
    let mut pos = 0;
    while pos < data.len() {
        let header = data.get(pos..pos + 8)?;
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        // We do not write next to atoms with an extended size, or that extend to the end of the file.
        if size < 8 || pos + size > data.len() {
            return None;
        }
        children.push((header[4..8].try_into().ok()?, pos..pos + size));
        pos += size;
    }
    Some(children)
}

/// Find the space that the `ilst` atom of an MP4 file can be written into: the atom and the
/// `free` atoms around it. Returns the offset of the space in the file and its contents.
fn mp4_ilst_space(file: &File) -> io::Result<Option<(u64, Vec<u8>)>> {
    let file_len = file.metadata()?.len();
    let mut pos = 0;
    let (moov_start, moov) = loop {
        let mut header = [0; 16];
        if pos + MP4_ATOM_HEADER_SIZE > file_len {
            return Ok(None);
        }
        file.read_exact_at(&mut header[..8], pos)?;
        let (size, header_size) = match u32::from_be_bytes([header[0], header[1], header[2], header[3]]) {
            0 => (file_len - pos, 8),
            1 => {
                file.read_exact_at(&mut header[8..], pos)?;
                let size = u64::from_be_bytes(header[8..].try_into().map_err(io::Error::other)?);
                (size, 16)
            }
            size => (u64::from(size), 8),
        };
        if size < header_size || pos + size > file_len {
            return Ok(None);
        }
        if &header[4..8] == b"moov" {
            break (
                pos + header_size,
                read_range(file, pos + header_size, size - header_size)?,
            );
        }
        pos += size;
    };
    let find = |data: &[u8], name: &[u8; 4]| -> Option<std::ops::Range<usize>> {
        let (_, range) = mp4_children(data)?.into_iter().find(|(ident, _)| ident == name)?;
        Some(range.start + 8..range.end)
    };
    let space = (|| {
        let udta = find(&moov, b"udta")?;
        let mut meta = find(&moov[udta.clone()], b"meta")?;
        meta = udta.start + meta.start..udta.start + meta.end;
        // The `meta` atom starts with its version and flags, except in some QuickTime files.
        if moov.get(meta.start + 4..meta.start + 8)? != b"hdlr" {
            meta.start += 4;
        }
        let children = mp4_children(moov.get(meta.clone())?)?;
        let ilst = children.iter().position(|(ident, _)| ident == b"ilst")?;
        let is_free = |i: &usize| &children[*i].0 == b"free";
        let first = (0..ilst).rev().take_while(is_free).last().unwrap_or(ilst);
        let last = (ilst + 1..children.len()).take_while(is_free).last().unwrap_or(ilst);
        Some(meta.start + children[first].1.start..meta.start + children[last].1.end)
    })();
    Ok(space.map(|space| (moov_start + space.start as u64, moov[space].to_vec())))
}

/// Write the tags of an MP4 file into the space that the tags and their padding take up. Returns
/// false if they do not fit.
fn mp4_save_in_place(m: &Mp4File, file: &File) -> Result<bool> {
    let Some(ilst) = m.ilst().filter(|ilst| !ilst.is_empty()) else {
        return Ok(false);
    };
    let Some((offset, old)) = mp4_ilst_space(file).map_err(write_error)? else {
        return Ok(false);
    };
    let mut new = vec![];
    ilst.dump_to(&mut new, WriteOptions::default()).map_err(write_error)?;
    // The rest of the space becomes one `free` atom, which is at least as large as its header.
    let Some(free) = (old.len() as u64).checked_sub(new.len() as u64) else {
        return Ok(false);
    };
    if free != 0 {
        if free < MP4_ATOM_HEADER_SIZE || free > u64::from(u32::MAX) {
            return Ok(false);
        }
        new.extend_from_slice(&(free as u32).to_be_bytes());
        new.extend_from_slice(b"free");
        new.resize(old.len(), 0);
    }
    write_changed(file, offset, &old, &new)?;
    Ok(true)
}

/// Write the whole MP4 file, and leave padding behind the tags. Lofty does not pad tags that
/// grew, so we have it write the tags along with a placeholder atom, and then write the tags
/// without the atom into the space of both.
fn mp4_save_with_padding(m: &mut Mp4File, file: &mut File) -> Result<()> {
    let options = WriteOptions::default();
    let placeholder = AtomIdent::Freeform {
        mean: Cow::Borrowed("net.sunsetglow.music"),
        name: Cow::Borrowed("PADDING"),
    };
    if let Some(ilst) = m.ilst_mut() {
        ilst.insert(Atom::new(
            placeholder.clone(),
            AtomData::UTF8(" ".repeat(PADDING_SIZE as usize)),
        ));
    }
    let saved = m.save_to(file, options).map_err(write_error);
    if let Some(ilst) = m.ilst_mut() {
        let _ = ilst.remove(&placeholder);
    }
    saved?;
    if !mp4_save_in_place(m, file)? {
        m.save_to(file, options).map_err(write_error)?;
    }
    Ok(())
}

fn retain_pictures(storage: &mut impl OggPictureStorage, keep: impl Fn(&Picture) -> bool) {
    let pictures = storage.remove_pictures();
    for (picture, information) in pictures {
        if keep(&picture) {
            // Only a picture that is too large fails to insert, and these were all read from the file.
            let _ = storage.insert_picture(picture, Some(information));
        }
    }
}

// ID3.

fn frame_id(key: &str) -> FrameId<'static> {
    FrameId::Valid(Cow::Owned(key.to_owned()))
}

/// The text of a timestamp frame, in the format that mutagen gives it.
fn id3_timestamp_text(t: &Timestamp) -> String {
    let mut text = format!("{:04}", t.year);
    let parts = [
        (t.month, '-'),
        (t.day, '-'),
        (t.hour, ' '),
        (t.minute, ':'),
        (t.second, ':'),
    ];
    for (part, separator) in parts {
        let Some(part) = part else { break };
        text.push_str(&format!("{separator}{part:02}"));
    }
    text
}

fn id3_text_values(value: &str) -> Vec<String> {
    value.split('\0').map(str::to_owned).collect()
}

/// The values of the frame with a key, which for a `TXXX` frame is `TXXX:{description}`.
fn id3_frame_values(t: &Id3v2Tag, key: &str) -> Option<Vec<String>> {
    t.into_iter()
        .rev()
        .find_map(|frame| match (frame, key.strip_prefix("TXXX:")) {
            (Frame::UserText(f), Some(description)) if f.description == description => {
                Some(id3_text_values(&f.content))
            }
            (Frame::Text(f), None) if f.id().as_str() == key => Some(id3_text_values(&f.value)),
            (Frame::Timestamp(f), None) if f.id().as_str() == key => Some(vec![id3_timestamp_text(&f.timestamp)]),
            _ => None,
        })
}

fn id3_get_tag(t: Option<&Id3v2Tag>, keys: &[&str], split: bool, first: bool) -> Option<String> {
    let t = t?;
    // The first tag that exists is the one that is read, even if it stores nothing.
    let values = keys.iter().find_map(|key| id3_frame_values(t, key))?;
    join_values(&values, split, first)
}

fn id3_get_paired_frame(t: Option<&Id3v2Tag>, role: &str) -> Option<String> {
    let people: Vec<&str> = t?.into_iter().find_map(|frame| match frame {
        Frame::KeyValue(f) if f.id().as_str() == "TIPL" => Some(
            f.key_value_pairs
                .iter()
                .filter(|(k, _)| k.to_lowercase() == role.to_lowercase())
                .map(|(_, v)| &**v)
                .collect(),
        ),
        _ => None,
    })?;
    Some(normalize_unicode(&people.join(r" \\ ")).into_owned())
}

/// Bring the tags of a freshly read MP3 file into the form that we read and write: one ID3v2.4 tag.
/// The fields of an ID3v1 tag that the ID3v2 tag lacks are merged into it, and the frames of older
/// versions are converted. This is what mutagen does when it loads a file, and we flush the result.
fn id3_translate(m: &mut MpegFile) {
    if m.id3v2().is_none() && m.id3v1().is_none() {
        return;
    }
    let v1 = m.id3v1().cloned();
    if m.id3v2().is_none() {
        m.set_id3v2(Id3v2Tag::new());
    }
    let original_version = m.id3v2().map(Id3v2Tag::original_version);
    let t = m.id3v2_mut().expect("the tag was just created");
    let text =
        |key: &str, value: String| Frame::Text(TextInformationFrame::new(frame_id(key), TextEncoding::Latin1, value));
    let timestamp = |key: &str, year: u16, month: Option<u8>, day: Option<u8>| {
        let timestamp = Timestamp {
            year,
            month,
            day,
            ..Default::default()
        };
        Frame::Timestamp(TimestampFrame::new(frame_id(key), TextEncoding::Latin1, timestamp))
    };

    if let Some(v1) = v1 {
        let mut merge = |key: &str, frame: Option<Frame<'static>>| {
            if let Some(frame) = frame
                && t.get(&frame_id(key)).is_none()
            {
                t.insert(frame);
            }
        };
        let nonempty = |x: Option<String>| x.filter(|x| !x.is_empty());
        merge("TIT2", nonempty(v1.title).map(|x| text("TIT2", x)));
        merge("TPE1", nonempty(v1.artist).map(|x| text("TPE1", x)));
        merge("TALB", nonempty(v1.album).map(|x| text("TALB", x)));
        merge("TDRC", v1.year.map(|year| timestamp("TDRC", year, None, None)));
        merge(
            "TRCK",
            v1.track_number.filter(|n| *n != 0).map(|n| text("TRCK", n.to_string())),
        );
        merge(
            "TCON",
            v1.genre.filter(|g| *g != 255).map(|g| text("TCON", g.to_string())),
        );
        // We do not read the comment, but writing a track number to the ID3v1 tag leaves less room
        // for it there.
        const DESCRIPTION: &str = "ID3v1 Comment";
        let has_comment = (&*t)
            .into_iter()
            .any(|frame| matches!(frame, Frame::Comment(f) if f.description == DESCRIPTION));
        if let Some(comment) = nonempty(v1.comment)
            && !has_comment
        {
            let frame = CommentFrame::new(TextEncoding::Latin1, *b"eng", DESCRIPTION, comment);
            t.insert(Frame::Comment(frame));
        }
    }

    // The involved people frame of ID3v2.3, in a tag whose version should not have it. Lofty only
    // understands the one of an ID3v2.3 tag, which it converts itself.
    let involved_people = frame_id("IPLS");
    if let Some(Frame::Binary(f)) = t.get(&involved_people)
        && t.get(&frame_id("TIPL")).is_none()
        && let Some(people) = id3_decode_text(&f.data)
    {
        let people: Vec<&str> = people.split('\0').collect();
        let pairs: Vec<(Cow<'static, str>, Cow<'static, str>)> = people
            .chunks_exact(2)
            .map(|pair| (Cow::Owned(pair[0].to_owned()), Cow::Owned(pair[1].to_owned())))
            .collect();
        t.insert(Frame::KeyValue(KeyValueFrame::new(
            frame_id("TIPL"),
            TextEncoding::UTF8,
            pairs,
        )));
    }
    t.remove(&involved_people).for_each(drop);

    // Get rid of the "(xx)Foobar" format of genres.
    let genre = frame_id("TCON");
    if let Some(Frame::Text(f)) = t.get(&genre) {
        let genres = id3_genres(&f.value).join("\0");
        if genres != f.value {
            let encoding = f.encoding;
            t.insert(Frame::Text(TextInformationFrame::new(genre, encoding, genres)));
        }
    }

    // The older date frames, in a tag whose version should not have them. Lofty converts the ones of
    // an ID3v2.3 tag itself.
    let pop_text = |t: &mut Id3v2Tag, key: &str| {
        t.remove(&frame_id(key)).fold(None, |_, frame| match frame {
            Frame::Text(f) => Some(f.value.into_owned()),
            _ => None,
        })
    };
    let year = pop_text(t, "TYER");
    let day_month = pop_text(t, "TDAT");
    pop_text(t, "TIME");
    if t.get(&frame_id("TDRC")).is_none()
        && let Some(year) = year
        && let Some(date) = MusicDate::parse(year.split('\0').next().unwrap_or_default())
        && let Ok(year) = u16::try_from(date.year)
    {
        let (month, day) = match (date.month, date.day, day_month.as_deref()) {
            (Some(month), Some(day), _) => (Some(month), Some(day)),
            (_, _, Some(x)) if x.len() == 4 && x.bytes().all(|b| b.is_ascii_digit()) => {
                (x[2..].parse().ok(), x[..2].parse().ok())
            }
            _ => (None, None),
        };
        t.insert(timestamp("TDRC", year, month, day));
    }
    if let Some(original) = pop_text(t, "TORY")
        && t.get(&frame_id("TDOR")).is_none()
        && let Some(date) = MusicDate::parse(original.split('\0').next().unwrap_or_default())
        && let Ok(year) = u16::try_from(date.year)
    {
        t.insert(timestamp("TDOR", year, date.month, date.day));
    }
    // The dates that were converted from an older version are not in the encoding that we write.
    if original_version != Some(Id3v2Version::V4) {
        t.retain_mut(|frame| {
            if let Frame::Timestamp(f) = frame
                && matches!(f.id().as_str(), "TDRC" | "TDOR")
            {
                f.encoding = TextEncoding::Latin1;
            }
            true
        });
    }
}

/// Decode the content of a text frame: the byte that says which encoding the text is in, and then
/// the text. A terminator at the end of the text is left out.
fn id3_decode_text(data: &[u8]) -> Option<String> {
    let (encoding, text) = data.split_first()?;
    let utf16 = |text: &[u8], big_endian: bool| {
        let units: Vec<u16> = text
            .chunks_exact(2)
            .map(|unit| {
                let unit = [unit[0], unit[1]];
                if big_endian {
                    u16::from_be_bytes(unit)
                } else {
                    u16::from_le_bytes(unit)
                }
            })
            .collect();
        String::from_utf16(&units).ok()
    };
    let text = match encoding {
        0 => text.iter().map(|byte| char::from(*byte)).collect(),
        1 => match text {
            [0xff, 0xfe, text @ ..] => utf16(text, false)?,
            [0xfe, 0xff, text @ ..] => utf16(text, true)?,
            text => utf16(text, false)?,
        },
        2 => utf16(text, true)?,
        3 => String::from_utf8(text.to_vec()).ok()?,
        _ => return None,
    };
    Some(text.strip_suffix('\0').map(str::to_owned).unwrap_or(text))
}

static ID3_GENRE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^((?:\((?:[0-9]+|RX|CR)\))*)(.+)?").unwrap());

/// The genres of a `TCON` frame, which may refer to the genres of ID3v1 by their number.
fn id3_genres(value: &str) -> Vec<String> {
    let by_number = |x: &str| match x {
        "CR" => "Cover".to_owned(),
        "RX" => "Remix".to_owned(),
        _ => x
            .parse::<usize>()
            .ok()
            .and_then(|i| ID3V1_GENRES.get(i))
            .map_or("Unknown".to_owned(), |g| (*g).to_owned()),
    };
    let mut genres = vec![];
    for value in value.split('\0') {
        if value == "CR" || value == "RX" || (value.parse::<u16>().is_ok_and(|i| i < 256)) {
            genres.push(by_number(value));
        } else if let Some(m) = ID3_GENRE_REGEX.captures(value) {
            let mut new_genres = vec![];
            let ids = m.get(1).map_or("", |x| x.as_str());
            if !ids.is_empty() {
                new_genres.extend(ids[1..ids.len() - 1].split(")(").map(by_number));
            }
            if let Some(name) = m.get(2) {
                // "Unescaping" the first parenthesis.
                let name = name.as_str();
                let name = if name.starts_with("((") { &name[1..] } else { name };
                if !new_genres.iter().any(|g| g == name) {
                    new_genres.push(name.to_owned());
                }
            }
            genres.extend(new_genres);
        }
    }
    genres
}

fn id3_snapshot(t: &Id3v2Tag) -> TagSnapshot {
    let is_unset = |values: &[String]| values.iter().all(|v| is_unset_tag_value(v.as_bytes(), true));
    let mut snapshot: Vec<(String, String)> = t
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::Picture(_) => None,
            Frame::Text(f) => Some((
                f.id().to_string(),
                format!("{:?} {:?}", f.encoding, id3_text_values(&f.value)),
            )),
            Frame::Timestamp(f) => Some((
                f.id().to_string(),
                format!("{:?} {:?}", f.encoding, [id3_timestamp_text(&f.timestamp)]),
            )),
            Frame::UserText(f) => {
                let values = id3_text_values(&f.content);
                if f.description == "COMPOSITIONDATE" && is_unset(&values) {
                    return None;
                }
                Some((
                    format!("TXXX:{}", f.description),
                    format!("{:?} {values:?}", f.encoding),
                ))
            }
            frame => Some((frame.id_str().to_owned(), format!("{frame:?}"))),
        })
        .collect();
    snapshot.sort();
    TagSnapshot::Id3(snapshot)
}

fn id3_write_standard_tag(t: &mut Id3v2Tag, key: &str, value: Option<&str>) {
    t.remove(&frame_id(key)).for_each(drop);
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        // UTF-16 is the encoding that mutagen writes text in.
        t.insert(Frame::Text(TextInformationFrame::new(
            frame_id(key),
            TextEncoding::UTF16,
            value.to_owned(),
        )));
    }
}

fn id3_write_date_tag(t: &mut Id3v2Tag, key: &str, value: Option<&MusicDate>) {
    t.remove(&frame_id(key)).for_each(drop);
    if let Some(date) = value
        && let Ok(year) = u16::try_from(date.year)
    {
        let dated = date.month.is_some() || date.day.is_some();
        let timestamp = Timestamp {
            year,
            month: dated.then(|| date.month.unwrap_or(1)),
            day: dated.then(|| date.day.unwrap_or(1)),
            ..Default::default()
        };
        t.insert(Frame::Timestamp(TimestampFrame::new(
            frame_id(key),
            TextEncoding::UTF16,
            timestamp,
        )));
    }
}

fn id3_write_tag_with_description(t: &mut Id3v2Tag, description: &str, value: Option<&str>) {
    while t.remove_user_text(description).is_some() {}
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        let frame = ExtendedTextFrame::new(TextEncoding::UTF16, description.to_owned(), value.to_owned());
        t.insert(Frame::UserText(frame));
    }
}

/// Update the ID3v1 tag of a file that has one to the ID3v2 tag, so that the fields that we merged
/// from it when the file was opened do not bring a changed tag back.
fn id3_sync_v1(m: &mut MpegFile) {
    let Some(t) = m.id3v2() else { return };
    let get = |key: &str| id3_frame_values(t, key).map(|values| values.join("\0"));
    let title = get("TIT2");
    let artist = get("TPE1");
    let album = get("TALB");
    let year = get("TDRC").and_then(|x| x.get(..4).and_then(|x| x.parse().ok()));
    let track_number = get("TRCK").and_then(|x| x.split('/').next().and_then(|x| x.parse().ok()));
    let genre = get("TCON")
        .and_then(|x| ID3V1_GENRES.iter().position(|g| Some(*g) == x.split('\0').next()))
        .and_then(|i| u8::try_from(i).ok());
    let Some(v1) = m.id3v1_mut() else { return };
    v1.title = title;
    v1.artist = artist;
    v1.album = album;
    v1.year = year;
    v1.track_number = track_number;
    v1.genre = genre;
}

// MP4.

mod mp4 {
    use std::borrow::Cow;

    use lofty::mp4::AtomIdent;

    const fn rose(name: &'static str) -> AtomIdent<'static> {
        AtomIdent::Freeform {
            mean: Cow::Borrowed("net.sunsetglow.rose"),
            name: Cow::Borrowed(name),
        }
    }

    const fn itunes(name: &'static str) -> AtomIdent<'static> {
        AtomIdent::Freeform {
            mean: Cow::Borrowed("com.apple.iTunes"),
            name: Cow::Borrowed(name),
        }
    }

    pub const ID: AtomIdent<'static> = rose("ID");
    pub const RELEASEID: AtomIdent<'static> = rose("RELEASEID");
    pub const ORIGINALDATE: AtomIdent<'static> = rose("ORIGINALDATE");
    pub const COMPOSITIONDATE: AtomIdent<'static> = rose("COMPOSITIONDATE");
    pub const RECORDINGDATE: AtomIdent<'static> = rose("RECORDINGDATE");
    pub const SECONDARYGENRE: AtomIdent<'static> = rose("SECONDARYGENRE");
    pub const DESCRIPTOR: AtomIdent<'static> = rose("DESCRIPTOR");
    pub const EDITION: AtomIdent<'static> = rose("EDITION");
    pub const ITUNES_ORIGINALDATE: AtomIdent<'static> = itunes("ORIGINALDATE");
    pub const ITUNES_ORIGINALYEAR: AtomIdent<'static> = itunes("ORIGINALYEAR");
    pub const LABEL: AtomIdent<'static> = itunes("LABEL");
    pub const CATALOGNUMBER: AtomIdent<'static> = itunes("CATALOGNUMBER");
    pub const MEDIA: AtomIdent<'static> = itunes("MEDIA");
    pub const RELEASETYPE: AtomIdent<'static> = itunes("RELEASETYPE");
    pub const MUSICBRAINZ_ALBUM_TYPE: AtomIdent<'static> = itunes("MusicBrainz Album Type");
    pub const REMIXER: AtomIdent<'static> = itunes("REMIXER");
    pub const PRODUCER: AtomIdent<'static> = itunes("PRODUCER");
    pub const CONDUCTOR: AtomIdent<'static> = itunes("CONDUCTOR");
    pub const DJMIXER: AtomIdent<'static> = itunes("DJMIXER");
    pub const TITLE: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9nam");
    pub const DATE: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9day");
    pub const ALBUM: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9alb");
    pub const GENRE: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9gen");
    pub const ALBUMARTIST: AtomIdent<'static> = AtomIdent::Fourcc(*b"aART");
    pub const ARTIST: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9ART");
    pub const COMPOSER: AtomIdent<'static> = AtomIdent::Fourcc(*b"\xa9wrt");
    pub const TRKN: AtomIdent<'static> = AtomIdent::Fourcc(*b"trkn");
    pub const DISK: AtomIdent<'static> = AtomIdent::Fourcc(*b"disk");
    pub const COVR: AtomIdent<'static> = AtomIdent::Fourcc(*b"covr");
}

#[derive(Debug, PartialEq, Eq)]
enum Mp4SnapshotValue {
    Text(String),
    Bytes(Vec<u8>),
    Pair(u16, u16),
    Other(String),
}

/// The text of a value that does not say what its type is. Mutagen reads such a value of a standard
/// text tag as text.
fn mp4_implicit_text(ident: &AtomIdent<'_>, data: &AtomData) -> Option<String> {
    match (ident, data) {
        (
            AtomIdent::Fourcc([0xa9, ..] | [b'a', b'A', b'R', b'T']),
            AtomData::Unknown {
                code: DataType::Reserved,
                data,
            },
        ) => String::from_utf8(data.clone()).ok(),
        _ => None,
    }
}

fn mp4_get_tag(t: Option<&Ilst>, keys: &[&AtomIdent<'_>], split: bool, first: bool) -> Option<String> {
    let t = t?;
    // The first tag that exists and is text is the one that is read, even if it stores nothing.
    let values = keys.iter().find_map(|key| {
        t.get(key)?
            .data()
            .map(|data| match data {
                AtomData::UTF8(x) | AtomData::UTF16(x) => Some(x.clone()),
                AtomData::Unknown { data, .. } if matches!(key, AtomIdent::Freeform { .. }) => {
                    String::from_utf8(data.clone()).ok()
                }
                data => mp4_implicit_text(key, data),
            })
            .collect::<Option<Vec<String>>>()
    })?;
    join_values(&values, split, first)
}

fn mp4_pair(data: &AtomData) -> Option<(u16, u16)> {
    match data {
        AtomData::Unknown { data, .. } if data.len() >= 6 => Some((
            u16::from_be_bytes([data[2], data[3]]),
            u16::from_be_bytes([data[4], data[5]]),
        )),
        _ => None,
    }
}

/// The number and the total of a track or disc number tag.
fn mp4_get_pair(t: Option<&Ilst>, key: &AtomIdent<'_>) -> Option<(u16, u16)> {
    t?.get(key)?.data().find_map(mp4_pair)
}

fn mp4_snapshot(t: &Ilst) -> TagSnapshot {
    let date_tags = [&mp4::DATE, &mp4::ORIGINALDATE, &mp4::COMPOSITIONDATE];
    let mut snapshot: Vec<(String, Vec<Mp4SnapshotValue>)> = t
        .into_iter()
        .filter(|atom| *atom.ident() != mp4::COVR)
        .filter_map(|atom| {
            let ident = atom.ident();
            let freeform = matches!(ident, AtomIdent::Freeform { .. });
            let pair = *ident == mp4::TRKN || *ident == mp4::DISK;
            let is_date_tag = date_tags.contains(&ident);
            let mut unset = true;
            let values = atom
                .data()
                .map(|data| match data {
                    AtomData::UTF8(x) | AtomData::UTF16(x) => {
                        unset &= is_unset_tag_value(x.as_bytes(), is_date_tag);
                        if freeform {
                            Mp4SnapshotValue::Bytes(x.clone().into_bytes())
                        } else {
                            Mp4SnapshotValue::Text(x.clone())
                        }
                    }
                    AtomData::Unknown { data, .. } if freeform => {
                        unset &= is_unset_tag_value(data, is_date_tag);
                        Mp4SnapshotValue::Bytes(data.clone())
                    }
                    data => match (mp4_implicit_text(ident, data), mp4_pair(data)) {
                        (Some(x), _) => {
                            unset &= is_unset_tag_value(x.as_bytes(), is_date_tag);
                            Mp4SnapshotValue::Text(x)
                        }
                        (None, Some((number, total))) if pair => {
                            unset = false;
                            Mp4SnapshotValue::Pair(number, total)
                        }
                        _ => {
                            unset = false;
                            Mp4SnapshotValue::Other(format!("{data:?}"))
                        }
                    },
                })
                .collect();
            (!unset).then(|| (format!("{ident:?}"), values))
        })
        .collect();
    snapshot.sort_by(|a, b| a.0.cmp(&b.0));
    TagSnapshot::Mp4(snapshot)
}

fn mp4_write_tag(t: &mut Ilst, key: &AtomIdent<'static>, value: Option<&str>) {
    t.remove(key).for_each(drop);
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        t.insert(Atom::new(key.clone(), AtomData::UTF8(value.to_owned())));
    }
}

fn mp4_write_pair(t: &mut Ilst, key: &AtomIdent<'static>, number: u16, total: u16) {
    t.remove(key).for_each(drop);
    let mut data = vec![0, 0];
    data.extend(number.to_be_bytes());
    data.extend(total.to_be_bytes());
    if *key == mp4::TRKN {
        data.extend([0, 0]);
    }
    t.insert(Atom::new(
        key.clone(),
        AtomData::Unknown {
            code: DataType::Reserved,
            data,
        },
    ));
}

// Vorbis comments, which FLAC, Ogg Vorbis, and Opus files have.

fn vorbis_get_tag(t: Option<&VorbisComments>, keys: &[&str], split: bool, first: bool) -> Option<String> {
    let t = t?;
    // The first tag that exists is the one that is read, even if it stores nothing.
    let values = keys.iter().find_map(|key| {
        let values: Vec<String> = t
            .items()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.to_owned())
            .collect();
        (!values.is_empty()).then_some(values)
    });
    let values = values?;
    join_values(&values, split, first)
}

fn vorbis_snapshot(t: &VorbisComments) -> TagSnapshot {
    let is_unset =
        |k: &str, v: &str| is_unset_tag_value(v.as_bytes(), matches!(k, "date" | "originaldate" | "compositiondate"));
    let items: Vec<(String, &str)> = t.items().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect();
    // A tag with multiple values is only empty if all of its values are.
    let mut snapshot: Vec<(String, String)> = items
        .iter()
        .filter(|(k, _)| k != "metadata_block_picture" && items.iter().any(|(k2, v)| k2 == k && !is_unset(k, v)))
        .map(|(k, v)| (k.clone(), (*v).to_owned()))
        .collect();
    snapshot.sort();
    TagSnapshot::Vorbis(snapshot)
}

fn vorbis_write_tag(t: &mut VorbisComments, key: &str, value: Option<&str>) {
    // Lofty removes keys case-sensitively, and keys are case-insensitive.
    let items: Vec<(String, String)> = t.take_items().filter(|(k, _)| !k.eq_ignore_ascii_case(key)).collect();
    for (k, v) in items {
        t.push(k, v);
    }
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        t.push(key.to_owned(), value.to_owned());
    }
}

/// Embed a front cover into an M4A file, in addition to the images that are already embedded, for
/// the tests of the modules that extract cover arts.
#[cfg(test)]
pub(crate) fn embed_m4a_cover(path: &Path, data: &[u8]) {
    let mut file = open_audio_file(path, true).unwrap();
    let AudioFile::Mp4(m) = &mut file else {
        panic!("{} is not an M4A file", path.display());
    };
    let picture = Picture::unchecked(data.to_vec())
        .pic_type(PictureType::CoverFront)
        .build();
    m.ilst_mut().unwrap().insert_picture(picture);
    file.save(path).unwrap();
}

#[cfg(test)]
pub(crate) mod tests {
    use lofty::id3::v2::AttachedPictureFrame;
    use lofty::picture::{MimeType, PictureInformation};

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

    fn artists(names: &[&str]) -> Vec<Artist> {
        names.iter().map(|name| Artist::new(*name)).collect()
    }

    #[test]
    fn test_split_tag() {
        assert_eq!(split_tag(Some(r"a \\ b")), ["a", "b"]);
        assert_eq!(split_tag(Some(r"a \ b")), [r"a \ b"]);
        assert_eq!(split_tag(Some("a;b")), ["a", "b"]);
        assert_eq!(split_tag(Some("a; b")), ["a", "b"]);
        assert_eq!(split_tag(Some("a vs. b")), ["a", "b"]);
        assert_eq!(split_tag(Some("a / b")), ["a", "b"]);
        assert_eq!(split_tag(Some("")), Vec::<String>::new());
        assert_eq!(split_tag(None), Vec::<String>::new());
    }

    #[test]
    fn test_genre_tag() {
        let genres = ["Deep House".to_owned(), "Ambient".to_owned()];
        assert_eq!(format_genre_tag(false, &genres), "Deep House;Ambient");
        let with_parents = format_genre_tag(true, &genres);
        let (written, parents) = with_parents.split_once(PARENT_GENRES_SEPARATOR).unwrap();
        assert_eq!(written, "Deep House;Ambient");
        assert!(parents.split(';').any(|parent| parent == "House"));
        assert!(parents.split(';').all(|parent| !genres.iter().any(|g| g == parent)));
        // The parent genres are not read back.
        assert_eq!(split_genre_tag(Some(&with_parents)), genres);
        assert_eq!(format_genre_tag(true, &[]), "");
    }

    #[test]
    fn test_parse_artist_string() {
        let parse = |main| {
            parse_artist_string(ArtistTags {
                main: Some(main),
                ..Default::default()
            })
        };
        assert_eq!(
            parse("A;B feat. C;D"),
            ArtistMapping {
                main: artists(&["A", "B"]),
                guest: artists(&["C", "D"]),
                ..Default::default()
            }
        );
        assert_eq!(
            parse("A pres. C;D"),
            ArtistMapping {
                djmixer: artists(&["A"]),
                main: artists(&["C", "D"]),
                ..Default::default()
            }
        );
        assert_eq!(
            parse("A performed by C;D"),
            ArtistMapping {
                composer: artists(&["A"]),
                main: artists(&["C", "D"]),
                ..Default::default()
            }
        );
        assert_eq!(
            parse("A pres. B;C feat. D;E"),
            ArtistMapping {
                djmixer: artists(&["A"]),
                main: artists(&["B", "C"]),
                guest: artists(&["D", "E"]),
                ..Default::default()
            }
        );
        // The roles of the other tags are merged with the ones in the main tag, without duplicates.
        assert_eq!(
            parse_artist_string(ArtistTags {
                main: Some("A remixed by B"),
                remixer: Some("B;C"),
                dj: Some("D"),
                ..Default::default()
            }),
            ArtistMapping {
                main: artists(&["A"]),
                remixer: artists(&["B", "C"]),
                djmixer: artists(&["D"]),
                ..Default::default()
            }
        );
    }

    #[test]
    fn test_format_artist_string_round_trips() {
        let mapping = ArtistMapping {
            main: artists(&["A", "B"]),
            guest: artists(&["C"]),
            remixer: artists(&["D"]),
            producer: artists(&["E"]),
            composer: artists(&["F"]),
            conductor: artists(&["G"]),
            djmixer: artists(&["H"]),
        };
        let formatted = format_artist_string(&mapping);
        assert_eq!(
            formatted,
            "H pres. F performed by A;B under. G feat. C remixed by D produced by E"
        );
        assert_eq!(
            parse_artist_string(ArtistTags {
                main: Some(&formatted),
                ..Default::default()
            }),
            mapping
        );
        // Aliases are not written.
        let mut alias = Artist::new("Alias");
        alias.alias = true;
        let mapping = ArtistMapping {
            main: vec![Artist::new("A"), alias],
            ..Default::default()
        };
        assert_eq!(format_artist_string(&mapping), "A");
    }

    #[test]
    fn test_with_previous_total() {
        assert_eq!(with_previous_total(Some("3"), Some("1/12")).as_deref(), Some("3/12"));
        assert_eq!(with_previous_total(Some("3"), Some("1")).as_deref(), Some("3"));
        assert_eq!(with_previous_total(Some("3/4"), Some("1/12")).as_deref(), Some("3/4"));
        assert_eq!(with_previous_total(Some(""), Some("1/12")).as_deref(), Some(""));
        assert_eq!(with_previous_total(None, Some("1/12")), None);
    }

    #[test]
    fn test_round_duration() {
        assert_eq!(round_duration(Duration::from_millis(1499)), 1);
        assert_eq!(round_duration(Duration::from_millis(1501)), 2);
        // A half rounds to the even second.
        assert_eq!(round_duration(Duration::from_millis(1500)), 2);
        assert_eq!(round_duration(Duration::from_millis(2500)), 2);
    }

    #[test]
    fn test_id3_genres() {
        assert_eq!(id3_genres("(17)"), ["Rock"]);
        assert_eq!(id3_genres("(4)Eurodisco"), ["Disco", "Eurodisco"]);
        assert_eq!(id3_genres("52"), ["Electronic"]);
        assert_eq!(id3_genres("(RX)(CR)"), ["Remix", "Cover"]);
        assert_eq!(id3_genres("((Not a number)"), ["(Not a number)"]);
        assert_eq!(id3_genres("House\0Techno"), ["House", "Techno"]);
    }

    const TEST_FILES: [(&str, &str, u64); 5] = [
        ("track1.flac", "1", 2),
        ("track2.m4a", "2", 2),
        ("track3.mp3", "3", 1),
        ("track4.vorbis.ogg", "4", 1),
        ("track5.opus.ogg", "5", 1),
    ];

    /// A copy of a test file that the test can write to.
    fn test_file(test: &str, filename: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("music-audiotags-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(filename);
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/Tagger")
            .join(filename);
        std::fs::copy(source, &path).unwrap();
        path
    }

    #[test]
    fn test_from_file() {
        for (filename, tracknumber, duration_sec) in TEST_FILES {
            let path = test_file("from_file", filename);
            let tags = AudioTags::from_file(&path).unwrap();
            let expected = AudioTags {
                id: None,
                release_id: None,
                tracktitle: Some(format!("Track {tracknumber}")),
                tracknumber: Some(tracknumber.to_owned()),
                tracktotal: Some(5),
                discnumber: Some("1".to_owned()),
                disctotal: Some(1),
                trackartists: ArtistMapping {
                    main: artists(&["Artist A", "Artist B"]),
                    guest: artists(&["Artist C", "Artist D"]),
                    remixer: artists(&["Artist AB", "Artist BC"]),
                    producer: artists(&["Artist CD", "Artist DE"]),
                    composer: artists(&["Artist EF", "Artist FG"]),
                    conductor: artists(&["Artist GH", "Artist HI"]),
                    djmixer: artists(&["Artist IJ", "Artist JK"]),
                },
                releasetitle: Some("A Cool Album".to_owned()),
                releasetype: "album".to_owned(),
                releasedate: Some(date(1990, 2, 5)),
                originaldate: Some(MusicDate::from_year(1990)),
                compositiondate: Some(MusicDateOrRange::Date(MusicDate::from_year(1984))),
                recordingdate: None,
                genre: vec!["Electronic".to_owned(), "House".to_owned()],
                secondarygenre: vec!["Minimal".to_owned(), "Ambient".to_owned()],
                descriptor: vec!["Lush".to_owned(), "Warm".to_owned()],
                edition: Some("Japan".to_owned()),
                label: vec!["A Cool Label".to_owned()],
                catalognumber: Some("DN-420".to_owned()),
                media: Some("CD".to_owned()),
                releaseartists: ArtistMapping {
                    main: artists(&["Artist A", "Artist B"]),
                    ..Default::default()
                },
                duration_sec,
                path: path.clone(),
            };
            assert_eq!(tags, expected, "{filename}");
        }
    }

    #[test]
    fn test_flush() {
        for (filename, _, _) in TEST_FILES {
            let path = test_file("flush", filename);
            let mut tags = AudioTags::from_file(&path).unwrap();
            tags.id = Some("ahaha".to_owned());
            tags.tracktitle = Some("New Títle".to_owned());
            tags.releasedate = Some(date(2001, 2, 3));
            tags.originaldate = None;
            tags.compositiondate = Some(MusicDateOrRange::Range(MusicDateRange {
                start: MusicDate::from_year(1780),
                end: MusicDate::new(1790, Some(3), Some(4)),
            }));
            tags.genre = vec!["Deep House".to_owned()];
            tags.label = vec![];
            tags.edition = None;
            tags.releasetype = "EP".to_owned();
            tags.trackartists = ArtistMapping {
                main: artists(&["A"]),
                guest: artists(&["B"]),
                ..Default::default()
            };
            tags.flush(false, true).unwrap();
            // Writing normalizes the release type.
            assert_eq!(tags.releasetype, "ep", "{filename}");
            assert_eq!(AudioTags::from_file(&path).unwrap(), tags, "{filename}");

            // The file is now flushed, so flushing it again does not write to it.
            let state = read_audio_file_state(false, &path).unwrap();
            assert!(!state.needs_tag_flush, "{filename}");
            let before = (
                std::fs::read(&path).unwrap(),
                std::fs::metadata(&path).unwrap().modified().unwrap(),
            );
            tags.flush(false, true).unwrap();
            let after = (
                std::fs::read(&path).unwrap(),
                std::fs::metadata(&path).unwrap().modified().unwrap(),
            );
            assert!(before == after, "{filename}");

            // Unless the genres are to be written with their parents.
            assert!(
                read_audio_file_state(true, &path).unwrap().needs_tag_flush,
                "{filename}"
            );

            tags.releasetype = "bananas".to_owned();
            assert!(
                matches!(tags.flush(false, true), Err(AudioTagsError::UnsupportedTagValueType(_))),
                "{filename}"
            );
        }
    }

    #[test]
    fn test_embedded_arts() {
        for (filename, _, _) in TEST_FILES {
            let path = test_file("embedded_arts", filename);
            let arts = read_embedded_arts(&path).unwrap();
            let state = read_audio_file_state(false, &path).unwrap();
            assert_eq!(state.has_embedded_art, !arts.is_empty(), "{filename}");
            assert!(
                !remove_embedded_arts(&path, &[b"other".to_vec()]).unwrap(),
                "{filename}"
            );
            assert_eq!(read_embedded_arts(&path).unwrap(), arts, "{filename}");
            if !arts.is_empty() {
                assert!(remove_embedded_arts(&path, &arts).unwrap(), "{filename}");
            }
            assert!(read_embedded_arts(&path).unwrap().is_empty(), "{filename}");
            let after = read_audio_file_state(false, &path).unwrap();
            assert!(!after.has_embedded_art, "{filename}");
            assert_eq!(after.tags, state.tags, "{filename}");
        }
    }

    #[test]
    fn test_unsupported_file() {
        let path = test_file("unsupported", "track1.flac");
        let renamed = path.with_extension("wav");
        std::fs::rename(&path, &renamed).unwrap();
        assert!(matches!(
            AudioTags::from_file(&renamed),
            Err(AudioTagsError::UnsupportedFiletype(_))
        ));
        let text = path.with_extension("mp3");
        std::fs::write(&text, "not audio").unwrap();
        assert!(matches!(
            AudioTags::from_file(&text),
            Err(AudioTagsError::UnsupportedFiletype(_))
        ));
    }

    /// The tags of a file as they are stored in it, which the tests read and write without going
    /// through `AudioTags`. A key is the name of a Vorbis comment, the ID of an ID3 frame
    /// (`TXXX:{description}` for a `TXXX` frame), or an MP4 atom (`----:{mean}:{name}` for a freeform
    /// atom).
    pub(crate) struct RawTags {
        file: AudioFile,
        path: PathBuf,
    }

    fn atom_ident(key: &str) -> AtomIdent<'static> {
        match key.strip_prefix("----:") {
            Some(freeform) => {
                let (mean, name) = freeform.split_once(':').unwrap();
                AtomIdent::Freeform {
                    mean: Cow::Owned(mean.to_owned()),
                    name: Cow::Owned(name.to_owned()),
                }
            }
            None => {
                let bytes: Vec<u8> = key.chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect();
                AtomIdent::Fourcc(bytes.try_into().unwrap())
            }
        }
    }

    impl RawTags {
        pub(crate) fn open(path: &Path) -> RawTags {
            RawTags {
                file: open_audio_file(path, true).unwrap(),
                path: path.to_owned(),
            }
        }

        /// The values of a tag, or None if the file does not have the tag.
        pub(crate) fn read(path: &Path, key: &str) -> Option<Vec<String>> {
            RawTags::open(path).get(key)
        }

        pub(crate) fn get(&self, key: &str) -> Option<Vec<String>> {
            match &self.file {
                AudioFile::Mp3(m) => id3_frame_values(m.id3v2().unwrap(), key),
                AudioFile::Mp4(m) => m.ilst().unwrap().get(&atom_ident(key)).map(|atom| {
                    atom.data()
                        .map(|data| match data {
                            AtomData::UTF8(x) | AtomData::UTF16(x) => x.clone(),
                            AtomData::Unknown { data, .. } => String::from_utf8_lossy(data).into_owned(),
                            other => panic!("unexpected data in {key}: {other:?}"),
                        })
                        .collect()
                }),
                AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => {
                    let values: Vec<String> = self
                        .file
                        .vorbis_comments()
                        .unwrap()
                        .items()
                        .filter(|(k, _)| k.eq_ignore_ascii_case(key))
                        .map(|(_, v)| v.to_owned())
                        .collect();
                    (!values.is_empty()).then_some(values)
                }
            }
        }

        fn vorbis_comments_mut(&mut self) -> &mut VorbisComments {
            match &mut self.file {
                AudioFile::Flac(m) => m.vorbis_comments_mut().unwrap(),
                AudioFile::Vorbis(m) => m.vorbis_comments_mut(),
                AudioFile::Opus(m) => m.vorbis_comments_mut(),
                AudioFile::Mp3(_) | AudioFile::Mp4(_) => panic!("not a file with Vorbis comments"),
            }
        }

        /// Replace the values of a tag, or delete the tag if there are no values. Lofty does not
        /// write an empty value: the files of `testdata/EmptyTags` have them.
        pub(crate) fn set(&mut self, key: &str, values: &[&str]) -> &mut RawTags {
            match &mut self.file {
                AudioFile::Mp3(m) => {
                    let t = m.id3v2_mut().unwrap();
                    let text = values.join("\0");
                    if let Some(description) = key.strip_prefix("TXXX:") {
                        while t.remove_user_text(description).is_some() {}
                        if !values.is_empty() {
                            t.insert(Frame::UserText(ExtendedTextFrame::new(
                                TextEncoding::UTF16,
                                description.to_owned(),
                                text,
                            )));
                        }
                    } else {
                        t.remove(&frame_id(key)).for_each(drop);
                        if !values.is_empty() {
                            t.insert(Frame::Text(TextInformationFrame::new(
                                frame_id(key),
                                TextEncoding::UTF16,
                                text,
                            )));
                        }
                    }
                }
                AudioFile::Mp4(m) => {
                    let t = m.ilst_mut().unwrap();
                    let ident = atom_ident(key);
                    t.remove(&ident).for_each(drop);
                    let data: Vec<AtomData> = values.iter().map(|v| AtomData::UTF8((*v).to_owned())).collect();
                    if let Some(atom) = Atom::from_collection(ident, data) {
                        t.insert(atom);
                    }
                }
                AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => {
                    let t = self.vorbis_comments_mut();
                    vorbis_write_tag(t, key, None);
                    for value in values {
                        t.push(key.to_owned(), (*value).to_owned());
                    }
                }
            }
            self
        }

        pub(crate) fn delete(&mut self, key: &str) -> &mut RawTags {
            self.set(key, &[])
        }

        pub(crate) fn save(&mut self) {
            self.file.save(&self.path).unwrap();
        }
    }

    /// The content and the modification time of a file, which a flush that has nothing to write
    /// leaves as they are.
    fn file_state(path: &Path) -> (Vec<u8>, std::time::SystemTime) {
        (
            std::fs::read(path).unwrap(),
            std::fs::metadata(path).unwrap().modified().unwrap(),
        )
    }

    fn needs_tag_flush(path: &Path) -> bool {
        read_audio_file_state(false, path).unwrap().needs_tag_flush
    }

    /// A copy of a file of a directory of `testdata`.
    fn fixture_file(directory: &str, test: &str, filename: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("music-audiotags-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(filename);
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata")
            .join(directory)
            .join(filename);
        std::fs::copy(source, &path).unwrap();
        path
    }

    /// A copy of a file of `testdata/EmptyTags`. They are the first 200 milliseconds of the files
    /// of `testdata/Tagger`, flushed by `AudioTags` and then edited with Mutagen, which can write an
    /// empty value.
    fn empty_tags_file(test: &str, filename: &str) -> PathBuf {
        fixture_file("EmptyTags", test, filename)
    }

    /// A copy of a file of `testdata/Layouts`. They are the first 200 milliseconds of the files of
    /// `testdata/Tagger`, saved by Mutagen without padding (`unpadded`) or without tags
    /// (`untagged`).
    fn layout_file(test: &str, filename: &str) -> PathBuf {
        fixture_file("Layouts", test, filename)
    }

    #[test]
    fn test_flush_empty_tags() {
        // Each file looks like one that an older version flushed: it has no media tag, and where
        // `empty_edition` is set, it has an edition tag with an empty value.
        for (filename, empty_edition, media_key, edition_key, catalognumber_key) in [
            ("empty-edition1.flac", true, "media", "edition", "catalognumber"),
            (
                "empty-edition2.m4a",
                true,
                "----:com.apple.iTunes:MEDIA",
                "----:net.sunsetglow.rose:EDITION",
                "----:com.apple.iTunes:CATALOGNUMBER",
            ),
            ("empty-edition5.opus.ogg", true, "media", "edition", "catalognumber"),
            // ID3 cannot store an empty frame.
            ("track3.mp3", false, "TMED", "TXXX:EDITION", "TXXX:CATALOGNUMBER"),
            ("track4.vorbis.ogg", false, "media", "edition", "catalognumber"),
        ] {
            let path = if empty_edition {
                let path = empty_tags_file("flush_empty_tags", filename);
                assert_eq!(RawTags::read(&path, media_key), None, "{filename}");
                // Lofty does not read the empty values of an MP4 atom.
                if !filename.ends_with(".m4a") {
                    assert_eq!(RawTags::read(&path, edition_key), raw_values(&[""]), "{filename}");
                }
                path
            } else {
                let path = test_file("flush_empty_tags", filename);
                AudioTags::from_file(&path).unwrap().flush(false, true).unwrap();
                RawTags::open(&path).delete(media_key).delete(edition_key).save();
                path
            };
            let before = file_state(&path);

            // Neither the missing tag nor the empty tag make the file worth rewriting.
            assert!(!needs_tag_flush(&path), "{filename}");
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.media, None, "{filename}");
            assert_eq!(af.edition, None, "{filename}");
            af.flush(false, true).unwrap();
            assert!(file_state(&path) == before, "{filename}");

            // Clearing a tag removes it from the file. The rewrite also strips the empty tag and
            // does not add one for the missing tag.
            assert_eq!(af.catalognumber.as_deref(), Some("DN-420"), "{filename}");
            af.catalognumber = None;
            af.flush(false, true).unwrap();
            for key in [catalognumber_key, edition_key, media_key] {
                assert_eq!(RawTags::read(&path, key), None, "{filename} {key}");
            }
            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.catalognumber, None, "{filename}");
            assert_eq!(af.edition, None, "{filename}");
            assert_eq!(af.media, None, "{filename}");
            assert!(!needs_tag_flush(&path), "{filename}");
        }
    }

    /// The keys of the release date, the original date, and the composition date in each file.
    const DATE_TAG_KEYS: [(&str, &str, &str, &str); 5] = [
        ("track1.flac", "date", "originaldate", "compositiondate"),
        (
            "track2.m4a",
            "\u{a9}day",
            "----:net.sunsetglow.rose:ORIGINALDATE",
            "----:net.sunsetglow.rose:COMPOSITIONDATE",
        ),
        ("track3.mp3", "TDRC", "TDOR", "TXXX:COMPOSITIONDATE"),
        ("track4.vorbis.ogg", "date", "originaldate", "compositiondate"),
        ("track5.opus.ogg", "date", "originaldate", "compositiondate"),
    ];

    #[test]
    fn test_flush_unset_dates() {
        for (filename, releasedate_key, originaldate_key, compositiondate_key) in DATE_TAG_KEYS {
            let path = test_file("flush_unset_dates", filename);
            let keys = [releasedate_key, originaldate_key, compositiondate_key];

            // A date that is not set is not written to the file.
            let mut af = AudioTags::from_file(&path).unwrap();
            af.releasedate = None;
            af.originaldate = None;
            af.compositiondate = None;
            af.flush(false, true).unwrap();
            for key in keys {
                assert_eq!(RawTags::read(&path, key), None, "{filename} {key}");
            }
            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(
                (af.releasedate, af.originaldate, af.compositiondate),
                (None, None, None),
                "{filename}"
            );
            assert!(!needs_tag_flush(&path), "{filename}");

            // Make the file look like one that an older version flushed, which wrote the string
            // `None` for the dates that were not set.
            let mut raw = RawTags::open(&path);
            for key in keys {
                raw.set(key, &["None"]);
            }
            raw.save();
            assert_eq!(
                RawTags::read(&path, compositiondate_key),
                Some(vec!["None".to_owned()]),
                "{filename}"
            );
            let before = file_state(&path);

            // Those tags do not make the file worth rewriting.
            assert!(!needs_tag_flush(&path), "{filename}");
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(
                (af.releasedate, af.originaldate, af.compositiondate),
                (None, None, None),
                "{filename}"
            );
            af.flush(false, true).unwrap();
            assert!(file_state(&path) == before, "{filename}");

            // They are stripped when the file is rewritten for another change.
            af.tracktitle = Some("Changed".to_owned());
            af.flush(false, true).unwrap();
            for key in keys {
                assert_eq!(RawTags::read(&path, key), None, "{filename} {key}");
            }
            assert_eq!(
                AudioTags::from_file(&path).unwrap().tracktitle.as_deref(),
                Some("Changed"),
                "{filename}"
            );
            assert!(!needs_tag_flush(&path), "{filename}");

            // A date other than the composition date cannot be a range.
            let mut raw = RawTags::open(&path);
            raw.set(compositiondate_key, &["1804-1808"])
                .set(originaldate_key, &["1804-1808"]);
            raw.save();
            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(
                af.compositiondate,
                Some(MusicDateOrRange::Range(MusicDateRange {
                    start: MusicDate::from_year(1804),
                    end: MusicDate::from_year(1808),
                })),
                "{filename}"
            );
        }
    }

    fn year_range(start: i32, end: i32) -> MusicDateOrRange {
        MusicDateOrRange::Range(MusicDateRange {
            start: MusicDate::from_year(start),
            end: MusicDate::from_year(end),
        })
    }

    fn raw_values(values: &[&str]) -> Option<Vec<String>> {
        Some(values.iter().map(|v| (*v).to_owned()).collect())
    }

    #[test]
    fn test_flush_compositiondate_range() {
        for (filename, _, _, key) in DATE_TAG_KEYS {
            let path = test_file("flush_compositiondate_range", filename);
            AudioTags::from_file(&path).unwrap().flush(false, true).unwrap();

            // A range written by another tagger is read as is, and does not make the file worth
            // rewriting.
            RawTags::open(&path).set(key, &["1804-1808"]).save();
            let before = file_state(&path);
            assert!(!needs_tag_flush(&path), "{filename}");
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.compositiondate, Some(year_range(1804, 1808)), "{filename}");
            af.flush(false, true).unwrap();
            assert!(file_state(&path) == before, "{filename}");
            // The other dates are untouched.
            assert_eq!(af.releasedate, Some(date(1990, 2, 5)), "{filename}");
            assert_eq!(af.originaldate, Some(MusicDate::from_year(1990)), "{filename}");

            // A range of full dates round trips through the file.
            let full = MusicDateOrRange::Range(MusicDateRange {
                start: date(1804, 3, 1),
                end: date(1808, 12, 22),
            });
            af.compositiondate = Some(full);
            af.flush(false, true).unwrap();
            assert_eq!(
                RawTags::read(&path, key),
                raw_values(&["1804-03-01/1808-12-22"]),
                "{filename}"
            );
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.compositiondate, Some(full), "{filename}");
            assert!(!needs_tag_flush(&path), "{filename}");

            // A range of years is written in the short format.
            af.compositiondate = Some(year_range(1804, 1808));
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), raw_values(&["1804-1808"]), "{filename}");
            assert_eq!(
                AudioTags::from_file(&path).unwrap().compositiondate,
                Some(year_range(1804, 1808)),
                "{filename}"
            );

            // A range in another accepted format is read, and rewritten in the canonical format on
            // flush.
            RawTags::open(&path).set(key, &["1804 – 1808"]).save();
            let mut state = read_audio_file_state(false, &path).unwrap();
            assert_eq!(state.tags.compositiondate, Some(year_range(1804, 1808)), "{filename}");
            assert!(state.needs_tag_flush, "{filename}");
            state.tags.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), raw_values(&["1804-1808"]), "{filename}");
            assert!(!needs_tag_flush(&path), "{filename}");

            // A single date replaces the range, and clearing the date removes the tag.
            let mut af = AudioTags::from_file(&path).unwrap();
            let single = MusicDateOrRange::Date(MusicDate::from_year(1808));
            af.compositiondate = Some(single);
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), raw_values(&["1808"]), "{filename}");
            assert_eq!(
                AudioTags::from_file(&path).unwrap().compositiondate,
                Some(single),
                "{filename}"
            );
            af.compositiondate = None;
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), None, "{filename}");
            assert_eq!(AudioTags::from_file(&path).unwrap().compositiondate, None, "{filename}");
        }
    }

    /// The key of the recording date in each file.
    const RECORDINGDATE_TAG_KEYS: [(&str, &str); 5] = [
        ("track1.flac", "recordingdate"),
        ("track2.m4a", "----:net.sunsetglow.rose:RECORDINGDATE"),
        ("track3.mp3", "TXXX:RECORDINGDATE"),
        ("track4.vorbis.ogg", "recordingdate"),
        ("track5.opus.ogg", "recordingdate"),
    ];

    /// Assert that the file has nothing to flush, and that flushing it leaves it as it is.
    #[track_caller]
    fn assert_flush_is_noop(path: &Path) {
        let before = file_state(path);
        let mut state = read_audio_file_state(false, path).unwrap();
        assert!(!state.needs_tag_flush, "{}", path.display());
        state.tags.flush(false, true).unwrap();
        assert!(file_state(path) == before, "{}", path.display());
    }

    #[test]
    fn test_flush_recordingdate() {
        for (filename, key) in RECORDINGDATE_TAG_KEYS {
            let path = test_file("flush_recordingdate", filename);
            AudioTags::from_file(&path).unwrap().flush(false, true).unwrap();
            let read = || AudioTags::from_file(&path).unwrap();

            // The recording date is optional. A file without one reads as None, and flushing it
            // does not add the tag or rewrite the file.
            let mut af = read();
            assert_eq!(af.recordingdate, None, "{filename}");
            assert_eq!(RawTags::read(&path, key), None, "{filename}");
            assert_flush_is_noop(&path);
            assert_eq!(RawTags::read(&path, key), None, "{filename}");

            // A single date round trips through the file, as a year and as a full date. So does a
            // range, of full dates and of years.
            let june_range = MusicDateOrRange::Range(MusicDateRange {
                start: date(1955, 6, 10),
                end: date(1955, 6, 16),
            });
            for (recordingdate, raw) in [
                (MusicDateOrRange::Date(MusicDate::from_year(1955)), "1955"),
                (MusicDateOrRange::Date(date(1955, 6, 10)), "1955-06-10"),
                (june_range, "1955-06-10/1955-06-16"),
                (year_range(1981, 1982), "1981-1982"),
            ] {
                af.recordingdate = Some(recordingdate);
                af.flush(false, true).unwrap();
                assert_eq!(RawTags::read(&path, key), raw_values(&[raw]), "{filename}");
                af = read();
                assert_eq!(af.recordingdate, Some(recordingdate), "{filename}");
                assert_flush_is_noop(&path);
            }

            // The other dates are untouched by the recording date.
            assert_eq!(af.releasedate, Some(date(1990, 2, 5)), "{filename}");
            assert_eq!(af.originaldate, Some(MusicDate::from_year(1990)), "{filename}");
            assert_eq!(
                af.compositiondate,
                Some(MusicDateOrRange::Date(MusicDate::from_year(1984))),
                "{filename}"
            );

            // A date that another tagger wrote in a format that we read, but do not write, is read
            // and left as it is in the file: reformatting it is not worth rewriting the file for.
            for (raw, lenient) in [
                ("1981 – 1982", year_range(1981, 1982)),
                ("1955-06-10T09:30:00", MusicDateOrRange::Date(date(1955, 6, 10))),
            ] {
                RawTags::open(&path).set(key, &[raw]).save();
                assert_eq!(read().recordingdate, Some(lenient), "{filename} {raw}");
                assert_flush_is_noop(&path);
                assert_eq!(RawTags::read(&path, key), raw_values(&[raw]), "{filename}");
                // It survives a rewrite of the file for another change too.
                let mut af = read();
                af.tracktitle = Some(format!("Changed {raw}"));
                af.flush(false, true).unwrap();
                assert_eq!(RawTags::read(&path, key), raw_values(&[raw]), "{filename}");
                let mut af = read();
                assert_eq!(af.tracktitle, Some(format!("Changed {raw}")), "{filename}");
                assert_eq!(af.recordingdate, Some(lenient), "{filename} {raw}");
                // And setting the same date again does not rewrite it.
                af.recordingdate = Some(lenient);
                af.flush(false, true).unwrap();
                assert_eq!(RawTags::read(&path, key), raw_values(&[raw]), "{filename}");
            }

            // A date that we cannot read is None, and is left in the file as well, also when the
            // file is rewritten for another change.
            for raw in ["June 1955", "None", "1955/1954"] {
                RawTags::open(&path).set(key, &[raw]).save();
                assert_eq!(read().recordingdate, None, "{filename} {raw}");
                assert_flush_is_noop(&path);
                let mut af = read();
                af.tracktitle = Some(format!("Changed {raw}"));
                af.flush(false, true).unwrap();
                assert_eq!(RawTags::read(&path, key), raw_values(&[raw]), "{filename}");
                let af = read();
                assert_eq!(af.tracktitle, Some(format!("Changed {raw}")), "{filename}");
                assert_eq!(af.recordingdate, None, "{filename} {raw}");
            }

            // Setting the recording date replaces the date that we cannot read.
            let year = MusicDateOrRange::Date(MusicDate::from_year(1955));
            let mut af = read();
            af.recordingdate = Some(year);
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), raw_values(&["1955"]), "{filename}");
            assert_eq!(read().recordingdate, Some(year), "{filename}");
            assert_flush_is_noop(&path);

            // Clearing the recording date removes the tag.
            let mut af = read();
            af.recordingdate = None;
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), None, "{filename}");
            assert_eq!(read().recordingdate, None, "{filename}");
            assert_flush_is_noop(&path);
        }
    }

    const VORBIS_COMMENT_FILES: [&str; 3] = ["track1.flac", "track4.vorbis.ogg", "track5.opus.ogg"];

    #[test]
    fn test_flush_recordingdate_vorbis_comment_key_case() {
        for filename in VORBIS_COMMENT_FILES {
            let path = test_file("flush_recordingdate_key_case", filename);
            AudioTags::from_file(&path).unwrap().flush(false, true).unwrap();

            // Other taggers write the key in uppercase. It is the same tag.
            RawTags::open(&path)
                .set("RECORDINGDATE", &["1955-06-10/1955-06-16"])
                .save();
            let contents = std::fs::read(&path).unwrap();
            let mut state = read_audio_file_state(false, &path).unwrap();
            assert_eq!(
                state.tags.recordingdate,
                Some(MusicDateOrRange::Range(MusicDateRange {
                    start: date(1955, 6, 10),
                    end: date(1955, 6, 16),
                })),
                "{filename}"
            );
            assert!(!state.needs_tag_flush, "{filename}");
            state.tags.flush(false, true).unwrap();
            assert!(std::fs::read(&path).unwrap() == contents, "{filename}");

            // Changing the date replaces the tag instead of adding a second one.
            let year = MusicDateOrRange::Date(MusicDate::from_year(1981));
            let mut af = AudioTags::from_file(&path).unwrap();
            af.recordingdate = Some(year);
            af.flush(false, true).unwrap();
            assert_eq!(
                RawTags::read(&path, "recordingdate"),
                raw_values(&["1981"]),
                "{filename}"
            );
            assert_eq!(
                AudioTags::from_file(&path).unwrap().recordingdate,
                Some(year),
                "{filename}"
            );
        }
    }

    /// A file whose Vorbis comment keys only differ in case from ours is not rewritten.
    #[test]
    fn test_flush_ignores_vorbis_comment_key_case() {
        for filename in VORBIS_COMMENT_FILES {
            let path = test_file("flush_ignores_key_case", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            af.media = Some("Digital Media".to_owned());
            af.flush(false, true).unwrap();

            // Rewrite every key in uppercase, as other taggers do.
            let mut raw = RawTags::open(&path);
            let t = raw.vorbis_comments_mut();
            let comments: Vec<(String, String)> = t.take_items().map(|(k, v)| (k.to_uppercase(), v)).collect();
            assert!(comments.contains(&("MEDIA".to_owned(), "Digital Media".to_owned())));
            for (k, v) in comments {
                t.push(k, v);
            }
            raw.save();
            let stored = RawTags::open(&path);
            let keys: Vec<&str> = stored.file.vorbis_comments().unwrap().items().map(|(k, _)| k).collect();
            assert!(keys.contains(&"MEDIA") && !keys.contains(&"media"), "{filename}");
            let before = file_state(&path);

            assert!(!needs_tag_flush(&path), "{filename}");
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.media.as_deref(), Some("Digital Media"), "{filename}");
            af.flush(false, true).unwrap();
            assert!(file_state(&path) == before, "{filename}");

            // A real change still rewrites the file.
            af.media = Some("CD".to_owned());
            af.flush(false, true).unwrap();
            assert_eq!(
                AudioTags::from_file(&path).unwrap().media.as_deref(),
                Some("CD"),
                "{filename}"
            );
            assert!(!needs_tag_flush(&path), "{filename}");
        }
    }

    /// A cleared label does not come back from the other tags that we read the label from.
    #[test]
    fn test_flush_cleared_label_with_alternate_label_tag() {
        for filename in VORBIS_COMMENT_FILES {
            let path = test_file("flush_cleared_label", filename);
            // The test file stores its label in the organization tag.
            assert_eq!(RawTags::read(&path, "label"), None, "{filename}");

            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.label, ["A Cool Label"], "{filename}");
            af.label = vec![];
            af.flush(false, true).unwrap();
            assert!(AudioTags::from_file(&path).unwrap().label.is_empty(), "{filename}");
        }
    }

    /// An empty value next to a nonempty value of the same tag is not ignored.
    #[test]
    fn test_flush_tag_with_empty_and_nonempty_values() {
        for (filename, key) in [
            ("empty-title1.flac", "title"),
            ("empty-title2.m4a", "\u{a9}nam"),
            ("empty-title5.opus.ogg", "title"),
        ] {
            let path = empty_tags_file("flush_empty_and_nonempty", filename);
            // Lofty does not read the empty values of an MP4 atom.
            if !filename.ends_with(".m4a") {
                assert_eq!(RawTags::read(&path, key), raw_values(&["", "Title"]), "{filename}");
            }

            let mut af = AudioTags::from_file(&path).unwrap();
            af.tracktitle = Some("Title".to_owned());
            af.flush(false, true).unwrap();
            assert_eq!(RawTags::read(&path, key), raw_values(&["Title"]), "{filename}");
        }
    }

    #[test]
    fn test_write_parent_genres() {
        let path = test_file("write_parent_genres", "track1.flac");
        let mut af = AudioTags::from_file(&path).unwrap();
        // Modify the djmixer artist too. This checks that we also clear the original djmixer tag,
        // so that the next read does not contain the artists that it had.
        af.trackartists.djmixer = artists(&["New"]);
        // Also test date writing.
        af.originaldate = Some(date(1990, 4, 20));
        af.flush(true, true).unwrap();

        // The parents show up in the raw tags, or not if there are no parents.
        assert_eq!(
            RawTags::read(&path, "genre"),
            raw_values(&["Electronic;House\\\\PARENTS:\\\\Dance;Electronic Dance Music"])
        );
        assert_eq!(RawTags::read(&path, "secondarygenre"), raw_values(&["Minimal;Ambient"]));

        let af = AudioTags::from_file(&path).unwrap();
        assert_eq!(af.genre, ["Electronic", "House"]);
        assert_eq!(af.secondarygenre, ["Minimal", "Ambient"]);
        assert_eq!(af.trackartists.djmixer, artists(&["New"]));
        assert_eq!(af.originaldate, Some(date(1990, 4, 20)));
    }

    /// Tags encoded in NFD are read in NFC.
    #[test]
    fn test_unicode_normalization() {
        let (nfc, nfd) = ("Hall\u{e9}", "Halle\u{301}");
        for (filename, _, _) in TEST_FILES {
            let path = test_file("unicode_normalization", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            af.tracktitle = Some(nfd.to_owned());
            af.releasetitle = Some(nfd.to_owned());
            af.label = vec![nfd.to_owned()];
            af.edition = Some(nfd.to_owned());
            af.trackartists = ArtistMapping {
                main: artists(&[nfd]),
                producer: artists(&[nfd]),
                ..Default::default()
            };
            af.flush(false, true).unwrap();

            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.tracktitle.as_deref(), Some(nfc), "{filename}");
            assert_eq!(af.releasetitle.as_deref(), Some(nfc), "{filename}");
            assert_eq!(af.label, [nfc], "{filename}");
            assert_eq!(af.edition.as_deref(), Some(nfc), "{filename}");
            assert_eq!(
                af.trackartists,
                ArtistMapping {
                    main: artists(&[nfc]),
                    producer: artists(&[nfc]),
                    ..Default::default()
                },
                "{filename}"
            );
        }
    }

    /// The nonstandard ID tags are read and written.
    #[test]
    fn test_id_assignment() {
        for (filename, _, _) in TEST_FILES {
            let path = test_file("id_assignment", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            af.id = Some("ahaha".to_owned());
            af.release_id = Some("bahaha".to_owned());
            af.flush(false, true).unwrap();

            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.id.as_deref(), Some("ahaha"), "{filename}");
            assert_eq!(af.release_id.as_deref(), Some("bahaha"), "{filename}");
        }
    }

    #[test]
    fn test_releasetype_normalization() {
        for (filename, _, _) in TEST_FILES {
            let path = test_file("releasetype_normalization", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.releasetype, "album", "{filename}");
            // Flushing a value that is not a release type fails.
            af.releasetype = "lalala".to_owned();
            assert!(
                matches!(af.flush(false, true), Err(AudioTagsError::UnsupportedTagValueType(_))),
                "{filename}"
            );
            // Unless it is not validated, and then it is read as unknown.
            af.releasetype = "lalala".to_owned();
            af.flush(false, false).unwrap();
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.releasetype, "unknown", "{filename}");
            // The read is case insensitive.
            af.releasetype = "ALBUM".to_owned();
            af.flush(false, false).unwrap();
            assert_eq!(AudioTags::from_file(&path).unwrap().releasetype, "album", "{filename}");
        }
    }

    /// The cases of the date ranges that another tagger or an older version wrote.
    #[test]
    fn test_music_date_range_parse_and_format() {
        let range = |start, end| Some(MusicDateOrRange::Range(MusicDateRange { start, end }));
        let single = |date| Some(MusicDateOrRange::Date(date));
        let year = MusicDate::from_year;
        let cases = [
            ("1804-03-01T00:00:00Z", single(date(1804, 3, 1)), "1804-03-01"),
            ("0800", single(year(800)), "0800"),
            ("1804 / 1808", range(year(1804), year(1808)), "1804-1808"),
            ("0800-0900", range(year(800), year(900)), "0800-0900"),
            (
                "1804-03-01/1804-03-02",
                range(date(1804, 3, 1), date(1804, 3, 2)),
                "1804-03-01/1804-03-02",
            ),
            ("None", None, ""),
            ("c. 1804", None, ""),
            ("1804-1806-1808", None, ""),
            ("1804-08", None, ""),
            ("804-808", None, ""),
        ];
        for (input, expected, formatted) in cases {
            let parsed = MusicDateRange::parse(input);
            assert_eq!(parsed, expected, "parsing {input:?}");
            if let Some(parsed) = parsed {
                assert_eq!(parsed.to_string(), formatted, "formatting {input:?}");
                // The canonical format parses back into the same value.
                assert_eq!(MusicDateRange::parse(formatted), expected, "parsing {formatted:?}");
            }
        }
        // A plain date is never a range.
        assert_eq!(MusicDate::parse("1804-1808"), None);
        assert_eq!(MusicDate::parse("1804/1808"), None);
    }

    /// Embed an image into an audio file, in addition to the images that are already embedded.
    fn embed_art(path: &Path, data: &[u8], pic_type: PictureType) {
        let mut raw = RawTags::open(path);
        let description = raw.file.pictures().len().to_string();
        let picture = Picture::unchecked(data.to_vec())
            .pic_type(pic_type)
            .mime_type(MimeType::Jpeg)
            .description(description)
            .build();
        let information = Some(PictureInformation::default());
        match &mut raw.file {
            AudioFile::Mp3(m) => {
                let frame = AttachedPictureFrame::new(TextEncoding::UTF8, picture);
                m.id3v2_mut().unwrap().insert(Frame::Picture(frame));
            }
            AudioFile::Mp4(m) => m.ilst_mut().unwrap().insert_picture(picture),
            AudioFile::Flac(m) => {
                m.insert_picture(picture, information).unwrap();
            }
            AudioFile::Vorbis(m) => {
                m.vorbis_comments_mut().insert_picture(picture, information).unwrap();
            }
            AudioFile::Opus(m) => {
                m.vorbis_comments_mut().insert_picture(picture, information).unwrap();
            }
        }
        raw.save();
    }

    #[test]
    fn test_embedded_arts_order() {
        let (front, back) = (b"front".to_vec(), b"back".to_vec());
        for (filename, _, _) in TEST_FILES {
            let path = test_file("embedded_arts_order", filename);
            // Some of the test files come with an embedded image.
            let arts = read_embedded_arts(&path).unwrap();
            remove_embedded_arts(&path, &arts).unwrap();
            assert!(read_embedded_arts(&path).unwrap().is_empty(), "{filename}");
            assert!(
                !remove_embedded_arts(&path, std::slice::from_ref(&front)).unwrap(),
                "{filename}"
            );

            // The front cover is read first, wherever it is in the file. MP4 has no picture types:
            // its first image is the cover.
            if filename.ends_with(".m4a") {
                embed_art(&path, &front, PictureType::CoverFront);
                embed_art(&path, &back, PictureType::CoverBack);
            } else {
                embed_art(&path, &back, PictureType::CoverBack);
                embed_art(&path, &front, PictureType::CoverFront);
            }
            assert_eq!(
                read_embedded_arts(&path).unwrap(),
                [front.clone(), back.clone()],
                "{filename}"
            );

            assert!(
                !remove_embedded_arts(&path, &[b"other".to_vec()]).unwrap(),
                "{filename}"
            );
            assert!(
                remove_embedded_arts(&path, std::slice::from_ref(&front)).unwrap(),
                "{filename}"
            );
            assert_eq!(
                read_embedded_arts(&path).unwrap(),
                std::slice::from_ref(&back),
                "{filename}"
            );
            assert!(
                remove_embedded_arts(&path, std::slice::from_ref(&back)).unwrap(),
                "{filename}"
            );
            assert!(read_embedded_arts(&path).unwrap().is_empty(), "{filename}");
            // The other tags are untouched.
            assert_eq!(
                AudioTags::from_file(&path).unwrap().releasetitle.as_deref(),
                Some("A Cool Album"),
                "{filename}"
            );
        }
    }

    #[test]
    fn test_flush_cleared_dates_stay_cleared() {
        let vorbis = [("year", "1990"), ("originalyear", "1990")];
        for (filename, aliases) in [
            ("track1.flac", vorbis),
            (
                "track2.m4a",
                [
                    ("----:com.apple.iTunes:ORIGINALDATE", "1990-02-05"),
                    ("----:com.apple.iTunes:ORIGINALYEAR", "1990"),
                ],
            ),
            ("track3.mp3", [("TYER", "1990"), ("TORY", "1990")]),
            ("track4.vorbis.ogg", vorbis),
            ("track5.opus.ogg", vorbis),
        ] {
            let path = test_file("flush_cleared_dates", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            af.originaldate = Some(date(1990, 2, 5));
            af.flush(false, true).unwrap();

            // Another tagger wrote the dates to the other tags that we read them from.
            let mut raw = RawTags::open(&path);
            for (key, value) in aliases {
                raw.set(key, &[value]);
            }
            raw.save();
            // ID3v2.4 has neither frame: its writers drop them.
            if !filename.ends_with(".mp3") {
                for (key, value) in aliases {
                    assert_eq!(RawTags::read(&path, key), raw_values(&[value]), "{filename} {key}");
                }
            }

            // Clearing the dates clears them from those tags too, so that they do not come back.
            let mut af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.releasedate, Some(date(1990, 2, 5)), "{filename}");
            assert_eq!(af.originaldate, Some(date(1990, 2, 5)), "{filename}");
            af.releasedate = None;
            af.originaldate = None;
            af.flush(false, true).unwrap();
            let af = AudioTags::from_file(&path).unwrap();
            assert_eq!(af.releasedate, None, "{filename}");
            assert_eq!(af.originaldate, None, "{filename}");
            for (key, _) in aliases {
                assert_eq!(RawTags::read(&path, key), None, "{filename} {key}");
            }
        }
    }

    /// The title of a file, as the tag library reads it without going through `AudioTags`.
    fn raw_title(path: &Path) -> String {
        let raw = RawTags::open(path);
        let key = match &raw.file {
            AudioFile::Mp3(_) => "TIT2",
            AudioFile::Mp4(_) => "\u{a9}nam",
            AudioFile::Flac(_) | AudioFile::Vorbis(_) | AudioFile::Opus(_) => "title",
        };
        raw.get(key).unwrap().remove(0)
    }

    /// A flush writes the tags into the padding of the file, instead of rewriting the file, and the
    /// files that it writes that way are well-formed.
    #[test]
    fn test_flush_writes_in_place() {
        for filename in ["track1.flac", "track2.m4a", "track3.mp3"] {
            let path = test_file("flush_writes_in_place", filename);
            let duration = RawTags::open(&path).file.duration();
            let flush_title = |title: &str| -> u64 {
                let mut af = AudioTags::from_file(&path).unwrap();
                af.tracktitle = Some(title.to_owned());
                af.flush(false, true).unwrap();
                // Our read, the read of the tag library, and the audio all survive the write.
                assert_eq!(AudioTags::from_file(&path).unwrap(), af, "{filename}");
                assert_eq!(raw_title(&path), title, "{filename}");
                assert_eq!(RawTags::open(&path).file.duration(), duration, "{filename}");
                std::fs::metadata(&path).unwrap().len()
            };

            // The first write may rewrite the file, which leaves padding behind the tags.
            let size = flush_title("Title");
            // Tags that grow and shrink within the padding leave the size of the file alone. Each
            // length leaves a different amount of padding, including amounts that are too small to
            // be padding.
            for n in 0..48 {
                assert_eq!(flush_title(&format!("{}b", "a".repeat(n))), size, "{filename} {n}");
            }
            assert_eq!(flush_title("Title"), size, "{filename}");

            // Tags that outgrow the padding grow the file, and leave new padding for the next
            // writes.
            let large = flush_title(&"c".repeat(50_000));
            assert!(large > size + 50_000, "{filename}");
            assert_eq!(flush_title(&"c".repeat(50_100)), large, "{filename}");
            assert_eq!(flush_title("Title"), large, "{filename}");
        }
    }

    /// The size of an ID3v2 tag as its header stores it: 7 bits per byte.
    fn syncsafe(size: usize) -> [u8; 4] {
        [21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8)
    }

    /// A flush handles the files that have no space for the tags where we look for it.
    #[test]
    fn test_flush_in_place_file_layouts() {
        let flush_twice = |path: &Path| {
            for title in ["First", "Second Title"] {
                let mut af = AudioTags::from_file(path).unwrap();
                af.tracktitle = Some(title.to_owned());
                af.flush(false, true).unwrap();
                let read = AudioTags::from_file(path).unwrap();
                assert_eq!(read.tracktitle.as_deref(), Some(title), "{}", path.display());
                assert_eq!(raw_title(path), title, "{}", path.display());
            }
        };
        let tagged_mp3 = std::fs::read(test_file("flush_layouts", "track3.mp3")).unwrap();
        let dir = std::env::temp_dir().join(format!("music-audiotags-{}-flush_layouts", std::process::id()));

        // An MP3 file without tags.
        assert_eq!(&tagged_mp3[..3], b"ID3");
        let id3v2_size = tagged_mp3[6..10]
            .iter()
            .fold(0, |size, byte| (size << 7) | usize::from(*byte));
        let mut untagged = tagged_mp3[10 + id3v2_size..].to_vec();
        if untagged[untagged.len() - 128..].starts_with(b"TAG") {
            untagged.truncate(untagged.len() - 128);
        }
        let path = dir.join("untagged.mp3");
        std::fs::write(&path, &untagged).unwrap();
        assert_eq!(AudioTags::from_file(&path).unwrap().tracktitle, None);
        flush_twice(&path);

        // An MP3 file without tags, whose audio starts behind padding. It is read as what its
        // extension says it is.
        let path = dir.join("zeros.mp3");
        std::fs::write(&path, [vec![0; 4096], untagged.clone()].concat()).unwrap();
        assert_eq!(AudioTags::from_file(&path).unwrap().tracktitle, None);

        // An MP3 file with an ID3v1 tag behind the audio, which is written along with the ID3v2
        // tag.
        let mut id3v1 = b"TAGTrack 3".to_vec();
        id3v1.resize(127, 0);
        id3v1.push(255);
        let path = dir.join("v1.mp3");
        std::fs::write(&path, [tagged_mp3, id3v1].concat()).unwrap();
        flush_twice(&path);
        let content = std::fs::read(&path).unwrap();
        assert!(content[content.len() - 128..].starts_with(b"TAGSecond Title\0"));

        // A FLAC file without padding, and one whose only metadata is the stream info.
        flush_twice(&layout_file("flush_layouts", "unpadded.flac"));
        let path = layout_file("flush_layouts", "untagged.flac");
        assert_eq!(AudioTags::from_file(&path).unwrap().tracktitle, None);
        flush_twice(&path);

        // A FLAC file with an ID3v2 tag in front of it, which stays there. The tag has the FLAC
        // marker in its text.
        let text = b"\x03ID3 fLaC Title";
        let frame = [b"TIT2", &syncsafe(text.len())[..], &[0, 0], text].concat();
        let header = [b"ID3\x04\x00\x00", &syncsafe(frame.len())[..], &frame].concat();
        let flac = std::fs::read(test_file("flush_layouts", "track1.flac")).unwrap();
        let path = dir.join("id3.flac");
        std::fs::write(&path, [header.clone(), flac].concat()).unwrap();
        for title in ["First", "Second Title"] {
            let mut af = AudioTags::from_file(&path).unwrap();
            af.tracktitle = Some(title.to_owned());
            af.flush(false, true).unwrap();
            assert_eq!(AudioTags::from_file(&path).unwrap(), af);
            assert!(
                std::fs::read(&path)
                    .unwrap()
                    .starts_with(&[&header[..], b"fLaC"].concat())
            );
        }

        // An M4A file without padding, and one without tags.
        flush_twice(&layout_file("flush_layouts", "unpadded.m4a"));
        let path = layout_file("flush_layouts", "untagged.m4a");
        assert_eq!(AudioTags::from_file(&path).unwrap().tracktitle, None);
        flush_twice(&path);
    }

    /// Tags which are larger than the part of the file that we read first are read.
    #[test]
    fn test_read_large_tags() {
        for filename in ["track1.flac", "track2.m4a", "track3.mp3"] {
            let path = test_file("read_large_tags", filename);
            let mut af = AudioTags::from_file(&path).unwrap();
            af.tracktitle = Some("t".repeat(300_000));
            af.genre = vec!["g".repeat(300_000), "Last Genre".to_owned()];
            af.flush(false, true).unwrap();

            assert!(AudioTags::from_file(&path).unwrap() == af, "{filename}");
            assert!(raw_title(&path) == "t".repeat(300_000), "{filename}");
        }
    }
}
