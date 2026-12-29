//! A library of real audio files for the tests of the modules that write to the source directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::audiotags::AudioTags;
use crate::cache::{list_releases, list_tracks, maybe_invalidate_cache_database, update_cache};
use crate::config::Config;

/// A directory for one test, which holds a configuration file, a cache, and a source directory
/// with a copy of the test releases. The directory is deleted when the test ends.
pub struct TestLibrary {
    dir: PathBuf,
    pub config: Config,
}

impl TestLibrary {
    pub fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "music-library-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cache")).unwrap();
        // The cache stores paths without their symlinks, and the temporary directory of macOS is
        // behind one (/tmp is /private/tmp), so the tests compare against the resolved directory.
        let dir = fs::canonicalize(&dir).unwrap();
        let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata");
        for release in ["Test Release 1", "Test Release 2", "Test Release 3"] {
            let destination = dir.join("source").join(release);
            fs::create_dir_all(&destination).unwrap();
            for entry in fs::read_dir(testdata.join(release)).unwrap() {
                let entry = entry.unwrap();
                fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
            }
        }

        let path = dir.join("config.toml");
        let text = format!(
            "music_source_dir = \"{0}/source\"\ncache_dir = \"{0}/cache\"\nvfs.mount_dir = \"{0}/mount\"\n\
             max_proc = 4\n",
            dir.display()
        );
        fs::write(&path, text).unwrap();
        let config = Config::parse(Some(&path)).unwrap();
        maybe_invalidate_cache_database(&config).unwrap();
        update_cache(&config, false, false).unwrap();
        Self { dir, config }
    }

    pub fn source_dir(&self) -> PathBuf {
        self.dir.join("source")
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

    /// The (title, ID) of each track, by title.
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

impl Drop for TestLibrary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
