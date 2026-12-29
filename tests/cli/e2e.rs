//! Walkthroughs of the `music` program over a real configuration file and a real source directory,
//! which exercise the parsing of the configuration, the invalidation of the cache, the resolution
//! of the arguments, and the call into the library together. Each test walks through a workflow
//! and spot-checks the result.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use music::testing::{TestLibrary, copy_dir, testdata};
use serde_json::Value;

use crate::common::{Output, music, music_with_config, release, strings, walkthrough_library};

fn run(library: &TestLibrary, args: &[&str]) -> Output {
    music(library, args).run()
}

fn json(library: &TestLibrary, args: &[&str]) -> Value {
    run(library, args).json()
}

fn count(library: &TestLibrary, args: &[&str]) -> usize {
    json(library, args).as_array().unwrap().len()
}

fn genres(library: &TestLibrary, title: &str) -> Vec<String> {
    release(library, title)["genres"]
        .as_array()
        .unwrap()
        .iter()
        .map(|genre| genre.as_str().unwrap().to_owned())
        .collect()
}

fn has_genre(library: &TestLibrary, title: &str, genre: &str) -> bool {
    genres(library, title).iter().any(|g| g == genre)
}

fn append_to_config(library: &TestLibrary, text: &str) {
    let mut file = fs::File::options().append(true).open(&library.config_path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

#[test]
fn test_entrypoint() {
    let library = walkthrough_library();
    assert!(!run(&library, &["version"]).stdout.trim().is_empty());
    // Expected errors are printed without a backtrace and exit with status code 1.
    let output = music(&library, &["releases", "print", "lalala"]).exits(1).run();
    assert!(output.stdout.contains("InvalidReleaseArgError"));
    assert_eq!(output.stderr, "");
    // A missing configuration file is also an expected error.
    let output = music_with_config(Path::new("/nonexistent.toml"), library.dir(), &["version"])
        .exits(1)
        .run();
    assert!(output.stdout.contains("ConfigNotFoundError"));
}

#[test]
fn test_releases() {
    let library = walkthrough_library();
    let titles = |matcher: &str| -> BTreeSet<String> {
        strings(&json(&library, &["releases", "print-all", matcher]), "releasetitle")
            .into_iter()
            .collect()
    };
    let set = |titles: &[&str]| -> BTreeSet<String> { titles.iter().map(|title| (*title).to_owned()).collect() };
    assert_eq!(
        strings(&json(&library, &["releases", "print-all"]), "releasetitle")
            .into_iter()
            .collect::<BTreeSet<_>>(),
        set(&["I Love Blackpink", "I Love NewJeans", "I Love Carly"])
    );
    assert_eq!(titles("releasetitle:NewJeans"), set(&["I Love NewJeans"]));
    assert_eq!(
        titles("releasetitle:NewJeans or releaseartist:BLACKPINK"),
        set(&["I Love NewJeans", "I Love Blackpink"])
    );
    assert_eq!(
        titles("not (releasetitle:NewJeans or releaseartist:BLACKPINK)"),
        set(&["I Love Carly"])
    );
    assert_eq!(
        titles("not ('releasetitle:^I Love' and genre:^K-Pop$)"),
        set(&["I Love Carly"])
    );
    assert_eq!(titles("not not releasetitle:'I Love Carly'"), set(&["I Love Carly"]));
    // A matcher that fails to parse prints where it went wrong.
    let output = music(&library, &["releases", "print-all", "releasetitle:I Love Carly"])
        .exits(1)
        .run();
    assert!(output.stdout.contains("Expected `and` or `or` between matchers"));
    let output = music(
        &library,
        &["releases", "print-all", "releasetitle:NewJeans and tracktitle:Track"],
    )
    .exits(1)
    .run();
    assert!(output.stdout.contains("tracktitle"));

    // Releases can be addressed by both ID and source path.
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    let rpath = blackpink["source_path"].as_str().unwrap();
    let print = || json(&library, &["releases", "print", rid]);
    assert_eq!(print(), json(&library, &["releases", "print", rpath]));

    assert_eq!(blackpink["new"], true);
    run(&library, &["releases", "toggle-new", rpath]);
    assert_eq!(print()["new"], false);
    assert_eq!(blackpink["favorite"], false);
    run(&library, &["releases", "toggle-favorite", rid]);
    assert_eq!(print()["favorite"], true);
    run(&library, &["releases", "set-rating", rid, "80"]);
    assert_eq!(print()["rating"], 80);
    run(&library, &["releases", "set-rating", rid, "--clear"]);
    assert!(print()["rating"].is_null());
    music(&library, &["releases", "set-rating", rid]).exits(2).run();

    let cover = library.dir().join("art.jpg");
    fs::write(&cover, "").unwrap();
    run(&library, &["releases", "set-cover", rid, cover.to_str().unwrap()]);
    assert_eq!(print()["cover_image_path"], format!("{rpath}/cover.jpg").as_str());
    run(&library, &["releases", "delete-cover", rid]);
    assert!(print()["cover_image_path"].is_null());
    // The tracks of the test release have an embedded PNG cover art.
    run(&library, &["reflush", rid]);
    assert!(print()["cover_image_path"].is_null());
    run(&library, &["reflush", "--extract-covers", rid]);
    assert_eq!(print()["cover_image_path"], format!("{rpath}/cover.png").as_str());

    run(
        &library,
        &["releases", "run-rule", "--dry-run", rid, "releasetitle/replace:Dry Run"],
    );
    assert_eq!(print()["releasetitle"], "I Love Blackpink");
    run(
        &library,
        &["releases", "run-rule", "--yes", rid, "releasetitle/replace:I Love Rosé"],
    );
    let edited = print();
    assert_eq!(edited["releasetitle"], "I Love Rosé");

    let track = edited["tracks"][0]["source_path"].as_str().unwrap();
    run(&library, &["releases", "create-single", track]);
    assert_eq!(count(&library, &["releases", "print-all", "releasetype:single"]), 1);

    // Renames happen only on an explicit reflush.
    assert!(rpath.ends_with("/Test Release 1"));
    // An empty release argument is an error, not a reflush of the whole library.
    music(&library, &["reflush", "--rename", ""]).exits(1).run();
    assert!(Path::new(rpath).is_dir());
    run(&library, &["reflush", "--rename", rid]);
    let renamed = PathBuf::from(print()["source_path"].as_str().unwrap());
    assert_eq!(
        renamed.file_name().unwrap().to_str(),
        Some("BLACKPINK - 1990. I Love Rose [FAVORITE]")
    );
    assert!(renamed.is_dir());

    run(&library, &["releases", "delete", rid]);
    assert!(!renamed.exists());
    assert_eq!(count(&library, &["releases", "print-all"]), 3);
}

#[test]
fn test_tracks() {
    let library = walkthrough_library();
    let tracks = json(&library, &["tracks", "print-all"]);
    assert_eq!(tracks.as_array().unwrap().len(), 6);
    for (matcher, expected) in [
        ("'tracktitle:^Track 1$'", 3),
        ("tracktitle:'^Track 1$' and not releasetitle:'I Love Blackpink'", 2),
        ("not ('tracktitle:^Track 1$' and releaseartist:BLACKPINK)", 5),
        ("not ('tracktitle:^Track 1$' or releaseartist:BLACKPINK)", 2),
        ("not not 'tracktitle:^Track 1$'", 3),
    ] {
        assert_eq!(
            count(&library, &["tracks", "print-all", matcher]),
            expected,
            "{matcher}"
        );
    }
    let output = music(&library, &["tracks", "print-all", "(tracktitle:Track"])
        .exits(1)
        .run();
    assert!(output.stdout.contains("Unclosed parenthesis"));

    // Tracks can be addressed by both ID and source path.
    let tid = tracks[0]["id"].as_str().unwrap();
    let tpath = tracks[0]["source_path"].as_str().unwrap();
    assert_eq!(
        json(&library, &["tracks", "print", tid]),
        json(&library, &["tracks", "print", tpath])
    );
    run(
        &library,
        &["tracks", "run-rule", "--yes", tpath, "tracktitle/replace:Whistle"],
    );
    assert_eq!(json(&library, &["tracks", "print", tid])["tracktitle"], "Whistle");
}

#[test]
fn test_collages() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    run(&library, &["collages", "create", "Rose Gold"]);
    run(
        &library,
        &[
            "collages",
            "add-release",
            "Rose Gold",
            blackpink["source_path"].as_str().unwrap(),
        ],
    );
    let collage = json(&library, &["collages", "print", "Rose Gold"]);
    assert_eq!(strings(&collage["releases"], "id"), [rid]);
    run(&library, &["collages", "rename", "Rose Gold", "Black Pink"]);
    assert_eq!(
        strings(&json(&library, &["collages", "print-all"]), "name"),
        ["Black Pink"]
    );
    run(&library, &["collages", "remove-release", "Black Pink", rid]);
    assert_eq!(
        json(&library, &["collages", "print", "Black Pink"])["releases"],
        serde_json::json!([])
    );
    run(&library, &["collages", "delete", "Black Pink"]);
    assert_eq!(json(&library, &["collages", "print-all"]), serde_json::json!([]));
}

#[test]
fn test_playlists() {
    let library = walkthrough_library();
    let track = json(&library, &["tracks", "print-all"])[0].clone();
    let tid = track["id"].as_str().unwrap();
    run(&library, &["playlists", "create", "Lala Lisa"]);
    run(
        &library,
        &[
            "playlists",
            "add-track",
            "Lala Lisa",
            track["source_path"].as_str().unwrap(),
        ],
    );
    let print = |name: &str| json(&library, &["playlists", "print", name]);
    assert_eq!(strings(&print("Lala Lisa")["tracks"], "id"), [tid]);
    let cover = library.dir().join("art.jpg");
    fs::write(&cover, "").unwrap();
    run(
        &library,
        &["playlists", "set-cover", "Lala Lisa", cover.to_str().unwrap()],
    );
    assert!(!print("Lala Lisa")["cover_image_path"].is_null());
    run(&library, &["playlists", "delete-cover", "Lala Lisa"]);
    assert!(print("Lala Lisa")["cover_image_path"].is_null());
    run(&library, &["playlists", "rename", "Lala Lisa", "Turtle Rabbit"]);
    assert_eq!(
        strings(&json(&library, &["playlists", "print-all"]), "name"),
        ["Turtle Rabbit"]
    );
    run(&library, &["playlists", "remove-track", "Turtle Rabbit", tid]);
    assert_eq!(print("Turtle Rabbit")["tracks"], serde_json::json!([]));
    run(&library, &["playlists", "delete", "Turtle Rabbit"]);
    assert_eq!(json(&library, &["playlists", "print-all"]), serde_json::json!([]));
}

#[test]
fn test_print_tag_entities() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    run(
        &library,
        &[
            "releases",
            "run-rule",
            "--yes",
            blackpink["id"].as_str().unwrap(),
            "label/add:YG",
            "descriptor/add:Loud",
        ],
    );
    for entity in ["artists", "genres", "labels", "descriptors"] {
        let names = strings(&json(&library, &[entity, "print-all"]), "name");
        assert!(!names.is_empty(), "{entity}");
        let printed = json(&library, &[entity, "print", &names[0]]);
        assert_eq!(printed["name"], names[0].as_str(), "{entity}");
        let releases = if entity == "artists" {
            &printed["roles"]["main"]
        } else {
            &printed["releases"]
        };
        assert!(!releases.as_array().unwrap().is_empty(), "{entity}");
    }
}

#[test]
fn test_rules() {
    let library = walkthrough_library();
    run(
        &library,
        &[
            "rules",
            "run",
            "--dry-run",
            "releasetitle:Blackpink",
            "genre/add:Dry Run",
        ],
    );
    assert!(!has_genre(&library, "I Love Blackpink", "Dry Run"));
    run(
        &library,
        &[
            "rules",
            "run",
            "--yes",
            "releasetitle:Blackpink",
            "genre/add:K-Pop Girl Group",
        ],
    );
    assert!(has_genre(&library, "I Love Blackpink", "K-Pop Girl Group"));

    // The matcher and the ignore matchers can be boolean expressions.
    run(
        &library,
        &[
            "rules",
            "run",
            "--yes",
            "not (releasetitle:Blackpink or releasetitle:'I Love Carly')",
            "genre/add:Not Blackpink",
            "--ignore",
            "'tracktitle:^Track 2$' and not tracknumber:^2$",
        ],
    );
    let with_genre: Vec<&str> = ["I Love Blackpink", "I Love NewJeans", "I Love Carly"]
        .into_iter()
        .filter(|title| has_genre(&library, title, "Not Blackpink"))
        .collect();
    assert_eq!(with_genre, ["I Love NewJeans"]);
    run(
        &library,
        &[
            "rules",
            "run",
            "--yes",
            "not not releasetitle:Carly and not genre:^K-Pop$",
            "tracktitle/replace:Call Me Maybe",
        ],
    );
    let tracks = json(&library, &["tracks", "print-all", "tracktitle:Call or not genre:Pop"]);
    let titles: Vec<(String, String)> = strings(&tracks, "releasetitle")
        .into_iter()
        .zip(strings(&tracks, "tracktitle"))
        .collect();
    assert_eq!(titles, vec![("I Love Carly".to_owned(), "Call Me Maybe".to_owned()); 2]);
    let output = music(
        &library,
        &["rules", "run", "--yes", "releasetitle:Carly and", "genre/add:Broken"],
    )
    .exits(1)
    .run();
    assert!(output.stdout.contains("Expected a matcher, found end of string"));
    assert!(!has_genre(&library, "I Love Carly", "Broken"));

    // Without --yes, the rule waits for a confirmation. Decline it.
    let output = music(
        &library,
        &["rules", "run", "releasetitle:Blackpink", "genre/add:Declined"],
    )
    .stdin("n\n")
    .run();
    assert!(output.stdout.contains("Write changes to 2 tracks? [Y/n]"));
    assert!(!has_genre(&library, "I Love Blackpink", "Declined"));

    // Stored rules are read from the configuration file.
    append_to_config(
        &library,
        "\n[[stored_metadata_rules]]\nmatcher = \"releasetitle:NewJeans\"\nactions = [\"genre/add:Stored\"]\n",
    );
    run(&library, &["rules", "run-stored", "--yes"]);
    assert!(has_genre(&library, "I Love NewJeans", "Stored"));
    assert!(!has_genre(&library, "I Love Blackpink", "Stored"));
    // A stored rule can spread a boolean expression with quoted patterns over multiple lines.
    append_to_config(
        &library,
        r#"
[[stored_metadata_rules]]
matcher = """
not (
    releasetitle:'I Love NewJeans'
    or "releasetitle:^I Love Carly$"
)
and not tracktitle:"^Track 2$"
"""
actions = ["tracktitle/replace:Stored Multiline"]
"#,
    );
    run(&library, &["rules", "run-stored", "--yes"]);
    let stored = json(&library, &["tracks", "print-all", "'tracktitle:^Stored Multiline$'"]);
    assert_eq!(strings(&stored, "releasetitle"), ["I Love Blackpink"]);
    assert_eq!(strings(&stored, "tracknumber"), ["1"]);
}

#[test]
fn test_cache_update_picks_up_source_changes() {
    let library = walkthrough_library();
    let source_dir = library.source_dir();
    copy_dir(&testdata().join("Collage 1"), &source_dir.join("!collages"));
    copy_dir(&testdata().join("Playlist 1"), &source_dir.join("!playlists"));
    copy_dir(&testdata().join("Tagger"), &source_dir.join("Tagger"));
    assert_eq!(count(&library, &["releases", "print-all"]), 3);
    run(&library, &["cache", "update"]);
    assert_eq!(count(&library, &["releases", "print-all"]), 4);
    assert_eq!(
        strings(&json(&library, &["collages", "print-all"]), "name"),
        ["Rose Gold"]
    );
    assert_eq!(
        strings(&json(&library, &["playlists", "print-all"]), "name"),
        ["Lala Lisa"]
    );
    run(&library, &["cache", "update", "--force"]);
    assert_eq!(count(&library, &["releases", "print-all"]), 4);
}
