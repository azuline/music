//! The libraries that the tests run over, and the helpers that the tests share.
//!
//! A test library is a directory with a configuration file, a read cache, a source directory, and
//! a mount directory. Each test makes its own, and the directory is deleted when the test ends.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::audiotags::AudioTags;
use crate::cache::{config_hash, connect, list_releases, list_tracks, maybe_invalidate_cache_database, update_cache};
use crate::config::Config;

/// The directory of the audio files, collages, and playlists that the tests copy.
pub fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

/// Copy a directory and everything in it. The copies keep the modification times of the files.
pub fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let destination = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), &destination).unwrap();
            let mtime = entry.metadata().unwrap().modified().unwrap();
            fs::File::options()
                .write(true)
                .open(&destination)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }
    }
}

/// Call `check` until it returns true or the timeout passes. Returns whether it returned true.
/// The tests of asynchronous behavior poll with this instead of sleeping.
pub fn retry_for(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if check() {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub struct TestLibrary {
    dir: PathBuf,
    pub config: Config,
    /// The configuration file that `config` was parsed from, for the tests that run the program.
    pub config_path: PathBuf,
}

impl TestLibrary {
    /// A library with an empty source directory and an empty cache.
    pub fn empty() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "music-library-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        for subdir in ["cache", "source", "mount"] {
            fs::create_dir_all(dir.join(subdir)).unwrap();
        }
        // The cache stores paths without their symlinks, and the temporary directory of macOS is
        // behind one (/tmp is /private/tmp), so the tests compare against the resolved directory.
        let dir = fs::canonicalize(&dir).unwrap();
        let config_path = dir.join("config.toml");
        fs::write(&config_path, config_text(&dir, "", "")).unwrap();
        let config = Config::parse(Some(&config_path)).unwrap();
        maybe_invalidate_cache_database(&config).unwrap();
        Self {
            dir,
            config,
            config_path,
        }
    }

    /// A library of the real audio files, collage, and playlist of `testdata`, and the cache of an
    /// update over them. This is the library for the tests that write to the source directory.
    pub fn new() -> Self {
        let library = Self::empty();
        for release in ["Test Release 1", "Test Release 2", "Test Release 3"] {
            copy_dir(&testdata().join(release), &library.source_dir().join(release));
        }
        copy_dir(&testdata().join("Collage 1"), &library.source_dir().join("!collages"));
        copy_dir(&testdata().join("Playlist 1"), &library.source_dir().join("!playlists"));
        update_cache(&library.config, false, false).unwrap();
        library
    }

    /// A library whose cache holds a fixed set of rows: releases `r1` to `r4`, tracks `t1` to `t5`,
    /// the collages `Rose Gold` and `Ruby Red`, and the playlists `Lala Lisa` and `Turtle Rabbit`.
    /// The source directory has an empty file for each row. This is the library for the tests of
    /// functions that read the cache.
    pub fn seeded() -> Self {
        let library = Self::empty();
        let source = library.source_dir();
        seed_cache(&library.config, &source);
        for release in ["r1", "r2", "r3", "r4"] {
            fs::create_dir(source.join(release)).unwrap();
            fs::write(source.join(release).join(format!(".rose.{release}.toml")), "").unwrap();
        }
        fs::create_dir(source.join("!collages")).unwrap();
        fs::create_dir(source.join("!playlists")).unwrap();
        for file in [
            "r1/01.m4a",
            "r1/02.m4a",
            "r2/01.m4a",
            "r3/01.m4a",
            "r4/01.m4a",
            "r2/cover.jpg",
            "!playlists/Lala Lisa.jpg",
            "!collages/Rose Gold.toml",
            "!collages/Ruby Red.toml",
            "!playlists/Lala Lisa.toml",
            "!playlists/Turtle Rabbit.toml",
        ] {
            fs::write(source.join(file), "").unwrap();
        }
        library
    }

    /// The rows of `seeded` with paths in `/dummy` and no files, for the tests that compare output
    /// that has paths in it.
    pub fn seeded_static() -> Self {
        let library = Self::empty();
        seed_cache(&library.config, Path::new("/dummy"));
        library
    }

    /// Set more of the configuration: `top_level` is TOML for the top of the configuration file,
    /// and `vfs` is TOML for its `[vfs]` table. This replaces what an earlier call set. The cache
    /// is kept, including when the new configuration would invalidate it.
    pub fn configure(&mut self, top_level: &str, vfs: &str) {
        fs::write(&self.config_path, config_text(&self.dir, top_level, vfs)).unwrap();
        self.config = Config::parse(Some(&self.config_path)).unwrap();
        connect(&self.config)
            .unwrap()
            .execute("UPDATE _schema_hash SET config_hash = ?1", [config_hash(&self.config)])
            .unwrap();
    }

    /// The directory that holds the configuration file and the directories of the library.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn source_dir(&self) -> PathBuf {
        self.dir.join("source")
    }

    pub fn mount_dir(&self) -> PathBuf {
        self.dir.join("mount")
    }

    /// The ID of the release in a directory of the source directory.
    pub fn release_id(&self, dirname: &str) -> String {
        list_releases(&self.config, None, true)
            .unwrap()
            .into_iter()
            .find(|r| r.source_path.ends_with(dirname))
            .unwrap_or_else(|| panic!("no release in {dirname}"))
            .id
    }

    /// The (release title/track title, ID) of each track, by title.
    pub fn track_ids(&self) -> Vec<(String, String)> {
        let mut tracks: Vec<_> = list_tracks(&self.config, None)
            .unwrap()
            .into_iter()
            .map(|t| (format!("{}/{}", t.release.releasetitle, t.tracktitle), t.id))
            .collect();
        tracks.sort();
        tracks
    }

    /// The tags of each audio file of a release directory, by file name.
    pub fn tags(&self, dirname: &str) -> Vec<AudioTags> {
        let mut paths: Vec<_> = fs::read_dir(self.source_dir().join(dirname))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "m4a"))
            .collect();
        paths.sort();
        paths.iter().map(|p| AudioTags::from_file(p).unwrap()).collect()
    }
}

impl Default for TestLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TestLibrary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn config_text(dir: &Path, top_level: &str, vfs: &str) -> String {
    format!(
        "music_source_dir = \"{0}/source\"\ncache_dir = \"{0}/cache\"\nmax_proc = 2\n{top_level}\n\
         [vfs]\nmount_dir = \"{0}/mount\"\n{vfs}\n",
        dir.display()
    )
}

fn seed_cache(c: &Config, source: &Path) {
    let conn = connect(c).unwrap();
    conn.execute_batch(&SEED.replace("{source}", &source.display().to_string()))
        .unwrap();
    // And update the full text search index too.
    conn.execute_batch(SEED_FULL_TEXT_SEARCH).unwrap();
}

const SEED: &str = "
INSERT INTO releases
       (id  , source_path    , cover_image_path , added_at                   , datafile_mtime, title      , releasetype , releasedate , originaldate, compositiondate, recordingdate           , catalognumber, edition , media, disctotal, new  , favorite, metahash)
VALUES ('r1', '{source}/r1', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 1', 'album'     , '2023'      , null        , null           , null                    , null         , null    , null , 1        , false, true    , '1')
     , ('r2', '{source}/r2', '{source}/r2/cover.jpg', '0000-01-01T00:00:00+00:00', '999'         , 'Release 2', 'album'     , '2021'      , '2019'      , null           , null                    , 'DG-001'     , 'Deluxe', 'CD' , 1        , true , false   , '2')
     , ('r3', '{source}/r3', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 3', 'album'     , '2021-04-20', null        , '1780'         , '1955-06-10/1955-06-16' , 'DG-002'     , null    , null , 1        , false, false   , '3')
     , ('r4', '{source}/r4', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 4', 'loosetrack', '2021-04-20', null        , '1780'         , null                    , 'DG-002'     , null    , null , 1        , false, false   , '4');

INSERT INTO releases_genres
       (release_id, genre             , position)
VALUES ('r1'      , 'Techno'          , 1)
     , ('r1'      , 'Deep House'      , 2)
     , ('r2'      , 'Modern Classical', 1);

INSERT INTO releases_secondary_genres
       (release_id, genre             , position)
VALUES ('r1'      , 'Rominimal'       , 1)
     , ('r1'      , 'Ambient'         , 2)
     , ('r2'      , 'Orchestral Music', 1);

INSERT INTO releases_descriptors
       (release_id, descriptor, position)
VALUES ('r1'      , 'Warm'    , 1)
     , ('r1'      , 'Hot'     , 2)
     , ('r2'      , 'Wet'     , 1);

INSERT INTO releases_labels
       (release_id, label         , position)
VALUES ('r1'      , 'Silk Music'  , 1)
     , ('r2'      , 'Native State', 1);

INSERT INTO tracks
       (id  , source_path      , source_mtime, title    , release_id, tracknumber, tracktotal, discnumber, duration_seconds, needs_tag_flush, has_embedded_art, metahash)
VALUES ('t1', '{source}/r1/01.m4a', '999'       , 'Track 1', 'r1'      , '01'       , 2         , '01'      , 120             , false          , false           , '1')
     , ('t2', '{source}/r1/02.m4a', '999'       , 'Track 2', 'r1'      , '02'       , 2         , '01'      , 240             , false          , false           , '2')
     , ('t3', '{source}/r2/01.m4a', '999'       , 'Track 1', 'r2'      , '01'       , 1         , '01'      , 120             , false          , false           , '3')
     , ('t4', '{source}/r3/01.m4a', '999'       , 'Track 1', 'r3'      , '01'       , 1         , '01'      , 120             , false          , false           , '4')
     , ('t5', '{source}/r4/01.m4a', '999'       , 'Track 1', 'r4'      , '01'       , 1         , '01'      , 120             , false          , false           , '5');

INSERT INTO releases_artists
       (release_id, artist           , role   , position)
VALUES ('r1'      , 'Techno Man'     , 'main' , 1)
     , ('r1'      , 'Bass Man'       , 'main' , 2)
     , ('r2'      , 'Violin Woman'   , 'main' , 1)
     , ('r2'      , 'Conductor Woman', 'guest', 2);

INSERT INTO tracks_artists
       (track_id, artist           , role   , position)
VALUES ('t1'    , 'Techno Man'     , 'main' , 1)
     , ('t1'    , 'Bass Man'       , 'main' , 2)
     , ('t2'    , 'Techno Man'     , 'main' , 1)
     , ('t2'    , 'Bass Man'       , 'main' , 2)
     , ('t3'    , 'Violin Woman'   , 'main' , 1)
     , ('t3'    , 'Conductor Woman', 'guest', 2);

INSERT INTO collages
       (name       , source_mtime)
VALUES ('Rose Gold', '999')
     , ('Ruby Red' , '999');

INSERT INTO collages_releases
       (collage_name, release_id, position, missing)
VALUES ('Rose Gold' , 'r1'      , 1       , false)
     , ('Rose Gold' , 'r2'      , 2       , false);

INSERT INTO playlists
       (name           , source_mtime, cover_path)
VALUES ('Lala Lisa'    , '999',        '{source}/!playlists/Lala Lisa.jpg')
     , ('Turtle Rabbit', '999',        null);

INSERT INTO playlists_tracks
       (playlist_name, track_id, position, missing)
VALUES ('Lala Lisa'  , 't1'    , 1       , false)
     , ('Lala Lisa'  , 't3'    , 2       , false);
";

const SEED_FULL_TEXT_SEARCH: &str = "
            INSERT INTO rules_engine_fts (
                rowid
              , tracktitle
              , tracknumber
              , discnumber
              , disctotal
              , releasetitle
              , releasedate
              , originaldate
              , compositiondate
              , recordingdate
              , catalognumber
              , media
              , edition
              , releasetype
              , genre
              , secondarygenre
              , descriptor
              , label
              , releaseartist
              , trackartist
              , new
              , favorite
            )
            SELECT
                t.rowid
              , process_string_for_fts(t.title) AS tracktitle
              , process_string_for_fts(t.tracknumber) AS tracknumber
              , process_string_for_fts(t.discnumber) AS discnumber
              , process_string_for_fts(r.disctotal) AS disctotal
              , process_string_for_fts(r.title) AS releasetitle
              , process_string_for_fts(r.releasedate) AS releasedate
              , process_string_for_fts(r.originaldate) AS originaldate
              , process_string_for_fts(r.compositiondate) AS compositiondate
              , process_string_for_fts(r.recordingdate) AS recordingdate
              , process_string_for_fts(r.catalognumber) AS catalognumber
              , process_string_for_fts(r.media) AS media
              , process_string_for_fts(r.edition) AS edition
              , process_string_for_fts(r.releasetype) AS releasetype
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rg.genre, ' '), '')) AS genre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rs.genre, ' '), '')) AS secondarygenre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rd.descriptor, ' '), '')) AS descriptor
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rl.label, ' '), '')) AS label
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ra.artist, ' '), '')) AS releaseartist
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ta.artist, ' '), '')) AS trackartist
              , process_string_for_fts(CASE WHEN r.new THEN 'true' ELSE 'false' END) AS new
              , process_string_for_fts(CASE WHEN r.favorite THEN 'true' ELSE 'false' END) AS favorite
            FROM tracks t
            JOIN releases r ON r.id = t.release_id
            LEFT JOIN releases_genres rg ON rg.release_id = r.id
            LEFT JOIN releases_secondary_genres rs ON rs.release_id = r.id
            LEFT JOIN releases_descriptors rd ON rd.release_id = r.id
            LEFT JOIN releases_labels rl ON rl.release_id = r.id
            LEFT JOIN releases_artists ra ON ra.release_id = r.id
            LEFT JOIN tracks_artists ta ON ta.track_id = t.id
            GROUP BY t.id
";
