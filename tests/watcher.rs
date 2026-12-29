//! Tests of the watchdog, which runs over a real source directory and updates the cache as the
//! files in it change.

use std::collections::BTreeSet;
use std::fs;
use std::sync::mpsc;
use std::time::Duration;

use music::cache::connect;
use music::testing::{TestLibrary, copy_dir, retry_for, testdata};
use music::watcher::start_watchdog;

/// How long the tests wait for the watchdog to act on a change.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Start the watchdog of a library, and return once it is watching: it would miss the changes
/// made before that. The watchdog runs for the rest of the test process.
fn start_watcher(library: &TestLibrary) {
    let c = library.config.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || {
        start_watchdog(
            &c,
            Some(Box::new(move || {
                let _ = ready_tx.send(());
            })),
        )
    });
    ready_rx
        .recv_timeout(TIMEOUT)
        .expect("timed out waiting for the watchdog to start");
}

/// The first column of the rows of a query over the cache.
fn column(library: &TestLibrary, sql: &str) -> BTreeSet<String> {
    let conn = connect(&library.config).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// Wait for the cache to hold the expected values of each query.
fn wait_for_cache(library: &TestLibrary, step: &str, expected: &[(&str, &[&str])]) {
    let matches = || expected.iter().all(|(sql, values)| column(library, sql) == set(values));
    assert!(retry_for(TIMEOUT, matches), "timed out waiting for the cache: {step}");
}

#[test]
fn test_watchdog_events() {
    let library = TestLibrary::empty();
    let src = library.source_dir();
    start_watcher(&library);
    let releases = "SELECT id FROM releases";
    let collages = "SELECT name FROM collages";
    let collage_releases = "SELECT release_id FROM collages_releases";
    let playlists = "SELECT name FROM playlists";

    copy_dir(&testdata().join("Test Release 2"), &src.join("Test Release 2"));
    wait_for_cache(&library, "create release", &[(releases, &["ilovecarly"])]);
    copy_dir(&testdata().join("Test Release 3"), &src.join("Test Release 3"));
    wait_for_cache(
        &library,
        "create another release",
        &[(releases, &["ilovecarly", "ilovenewjeans"])],
    );
    copy_dir(&testdata().join("Collage 1"), &src.join("!collages"));
    wait_for_cache(
        &library,
        "create collage",
        &[
            (collages, &["Rose Gold"]),
            (collage_releases, &["ilovecarly", "ilovenewjeans"]),
        ],
    );
    copy_dir(&testdata().join("Playlist 1"), &src.join("!playlists"));
    wait_for_cache(
        &library,
        "create playlist",
        &[
            (playlists, &["Lala Lisa"]),
            ("SELECT track_id FROM playlists_tracks", &["iloveloona", "ilovetwice"]),
        ],
    );

    // Create, rename, and delete unrelated files, which must not interfere with the rest.
    fs::write(src.join("hi.nfo"), "").unwrap();
    fs::rename(src.join("hi.nfo"), src.join("!collages/bye.haha")).unwrap();
    fs::rename(src.join("!collages/bye.haha"), src.join("!playlists/bye.haha")).unwrap();
    fs::remove_file(src.join("!playlists/bye.haha")).unwrap();

    fs::remove_dir_all(src.join("Test Release 2")).unwrap();
    wait_for_cache(&library, "delete release", &[(releases, &["ilovenewjeans"])]);
    fs::rename(src.join("Test Release 3"), src.join("lalala")).unwrap();
    let renamed = src.join("lalala");
    wait_for_cache(
        &library,
        "rename release",
        &[
            (releases, &["ilovenewjeans"]),
            ("SELECT source_path FROM releases", &[renamed.to_str().unwrap()]),
        ],
    );
    fs::remove_file(renamed.join("02.m4a")).unwrap();
    wait_for_cache(
        &library,
        "delete track",
        &[(
            "SELECT source_path FROM tracks",
            &[renamed.join("01.m4a").to_str().unwrap()],
        )],
    );

    fs::rename(
        src.join("!collages/Rose Gold.toml"),
        src.join("!collages/Black Pink.toml"),
    )
    .unwrap();
    wait_for_cache(
        &library,
        "rename collage",
        &[
            (collages, &["Black Pink"]),
            (collage_releases, &["ilovecarly", "ilovenewjeans"]),
        ],
    );
    fs::remove_file(src.join("!collages/Black Pink.toml")).unwrap();
    wait_for_cache(&library, "delete collage", &[(collages, &[])]);

    fs::rename(
        src.join("!playlists/Lala Lisa.toml"),
        src.join("!playlists/Turtle Rabbit.toml"),
    )
    .unwrap();
    wait_for_cache(&library, "rename playlist", &[(playlists, &["Turtle Rabbit"])]);
    fs::remove_file(src.join("!playlists/Turtle Rabbit.toml")).unwrap();
    wait_for_cache(&library, "delete playlist", &[(playlists, &[])]);
}
