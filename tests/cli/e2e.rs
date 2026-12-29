//! Walkthroughs of the `music` program over a real configuration file and a real source directory,
//! which exercise the parsing of the configuration, the invalidation of the cache, the resolution
//! of the arguments, and the call into the library together. Each test walks through a workflow
//! and spot-checks the result.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use music::audiotags::AudioTags;
use music::testing::{TestLibrary, copy_dir, retry_for, testdata};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::common::{
    Output, TIMEOUT, entries_with, entry_names, music, music_with_config, release, strings, wait_for_unmount,
    walkthrough_library,
};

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
    run(&library, &["releases", "toggle-new", rid]);
    assert_eq!(print()["new"], true);
    run(&library, &["releases", "toggle-new", rid]);
    assert_eq!(print()["new"], false);
    assert_eq!(blackpink["favorite"], false);
    run(&library, &["releases", "toggle-favorite", rid]);
    assert_eq!(print()["favorite"], true);
    run(&library, &["releases", "toggle-favorite", rpath]);
    assert_eq!(print()["favorite"], false);
    run(&library, &["releases", "toggle-favorite", rid]);
    assert_eq!(print()["favorite"], true);
    // A toggle reads the flag of the release first, so a release that is not there is an error.
    let missing = "018b268e-ff1e-7a0c-9ac8-7bbb282761f2";
    for command in ["toggle-new", "toggle-favorite"] {
        let output = music(&library, &["releases", command, missing]).exits(1).run();
        assert!(output.stdout.contains(&format!("Release {missing} does not exist")));
    }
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

/// Whether this machine can mount the virtual filesystem; see `common::mount`.
fn can_mount() -> bool {
    let library = TestLibrary::empty();
    crate::common::mount(&library).is_some()
}

/// The virtual filesystem that `music fs mount` mounted, which is unmounted when this is dropped.
/// The configuration file is restored before that, as the unmount command reads it.
struct DaemonMount<'a> {
    library: &'a TestLibrary,
    config: String,
}

impl<'a> DaemonMount<'a> {
    /// Mount the virtual filesystem and wait for a release to show up: mounting updates the cache
    /// in the background. Returns the directory of that release in the mount.
    fn new(library: &'a TestLibrary) -> (Self, PathBuf) {
        let config = fs::read_to_string(&library.config_path).unwrap();
        // The mount command leaves a daemon behind, and returns immediately.
        music(library, &["fs", "mount"]).run_daemon();
        let mount = Self { library, config };
        let releases = library.mount_dir().join("1. Releases");
        let mut release_dirs = vec![];
        assert!(
            retry_for(TIMEOUT, || {
                release_dirs = entries_with(&releases, "I Love NewJeans");
                !release_dirs.is_empty()
            }),
            "timed out waiting for the virtual filesystem to mount and the cache to update"
        );
        (mount, release_dirs.remove(0))
    }

    fn unmount(self) {
        let library = self.library;
        drop(self);
        wait_for_unmount(library);
    }
}

impl Drop for DaemonMount<'_> {
    fn drop(&mut self) {
        let _ = fs::write(&self.library.config_path, &self.config);
        let unmount = music(self.library, &["fs", "unmount"]);
        if std::thread::panicking() {
            // Do not hide the failure of the test behind a failure to unmount.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unmount.run()));
        } else {
            unmount.run();
        }
    }
}

#[test]
fn test_fs_mount_unmount() {
    if !can_mount() {
        return;
    }
    let library = walkthrough_library();
    let (mount, release_dir) = DaemonMount::new(&library);
    // Releases can be addressed by their path in the virtual filesystem.
    let printed = json(&library, &["releases", "print", release_dir.to_str().unwrap()]);
    assert_eq!(printed["releasetitle"], "I Love NewJeans");
    mount.unmount();
}

#[test]
fn test_fs_mount_operations() {
    if !can_mount() {
        return;
    }
    let mut library = walkthrough_library();
    library.configure("", "artists_pinned = [\"BLACKPINK\"]\npinned_prefix = \"+ \"\n");
    let mount_dir = library.mount_dir();
    let source_dir = library.source_dir();
    let (mount, release_dir) = DaemonMount::new(&library);

    // The mount belongs to the user that mounted it, who can read the files of the library in it.
    assert_eq!(fs::metadata(&mount_dir).unwrap().uid(), nix::unistd::getuid().as_raw());
    let track = entries_with(&release_dir, ".m4a").remove(0);
    let printed = json(&library, &["tracks", "print", track.to_str().unwrap()]);
    let source_track = PathBuf::from(printed["source_path"].as_str().unwrap());
    assert_eq!(fs::read(&track).unwrap(), fs::read(&source_track).unwrap());

    // Pinned artists are listed under the configured prefix.
    assert!(mount_dir.join("2. Artists/+ BLACKPINK").is_dir());
    assert!(!mount_dir.join("2. Artists/BLACKPINK").exists());

    // Create a collage with a decomposed name, as Finder does. The collage has the composed name,
    // and both names find it.
    let nfc: String = "Olé".nfc().collect();
    let nfd: String = "Olé".nfd().collect();
    assert_ne!(nfc, nfd);
    let collages = mount_dir.join("7. Collages");
    fs::create_dir(collages.join(&nfd)).unwrap();
    assert!(source_dir.join(format!("!collages/{nfc}.toml")).is_file());
    assert!(collages.join(&nfd).is_dir());
    assert!(collages.join(&nfc).is_dir());

    // Add the release to the collage, rename the collage, and remove the release from it.
    let status = std::process::Command::new("cp")
        .arg("-rp")
        .arg(&release_dir)
        .arg(collages.join(&nfd).join("anything"))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        strings(
            &json(&library, &["collages", "print", &nfc])["releases"],
            "releasetitle"
        ),
        ["I Love NewJeans"]
    );
    fs::rename(collages.join(&nfd), collages.join("Hype")).unwrap();
    assert!(!source_dir.join(format!("!collages/{nfc}.toml")).exists());
    let collage_releases = entries_with(&collages.join("Hype"), "I Love NewJeans");
    assert_eq!(collage_releases.len(), 1);
    assert!(
        collage_releases[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("1. ")
    );
    fs::remove_dir(&collage_releases[0]).unwrap();
    assert_eq!(
        json(&library, &["collages", "print", "Hype"])["releases"],
        serde_json::json!([])
    );
    fs::remove_dir(collages.join("Hype")).unwrap();
    assert!(!source_dir.join("!collages/Hype.toml").exists());

    // Write new tags to a track through the mount. They are applied once the file is closed.
    let edited = library.dir().join("edited.m4a");
    fs::copy(&source_track, &edited).unwrap();
    let mut tags = AudioTags::from_file(&edited).unwrap();
    tags.tracktitle = Some("Through The Mount".to_owned());
    tags.flush(library.config.write_parent_genres, false).unwrap();
    fs::write(&track, fs::read(&edited).unwrap()).unwrap();
    assert_eq!(
        AudioTags::from_file(&source_track).unwrap().tracktitle.as_deref(),
        Some("Through The Mount")
    );
    assert!(
        retry_for(TIMEOUT, || !entries_with(&release_dir, "Through The Mount.m4a")
            .is_empty()),
        "timed out waiting for the virtual filesystem to show the written tags"
    );

    // Delete the release.
    let source_release_dir = source_track.parent().unwrap();
    let printed = json(&library, &["releases", "print", source_release_dir.to_str().unwrap()]);
    fs::remove_dir(&release_dir).unwrap();
    assert!(!source_release_dir.exists());
    let ids = strings(&json(&library, &["releases", "print-all"]), "id");
    assert!(!ids.contains(&printed["id"].as_str().unwrap().to_owned()));
    mount.unmount();
}

#[test]
fn test_fs_reload() {
    if !can_mount() {
        return;
    }
    let library = walkthrough_library();
    let mount_dir = library.mount_dir();
    let config_path = &library.config_path;
    let base_config = fs::read_to_string(config_path).unwrap();
    // Without a mounted virtual filesystem, there is nothing to reload.
    music(&library, &["fs", "reload"]).exits(1).run();

    let (mount, release_dir) = DaemonMount::new(&library);
    let track = entries_with(&release_dir, ".m4a").remove(0);
    assert!(mount_dir.join("2. Artists/BLACKPINK").is_dir());
    // Hold a track open across the reloads.
    let mut file = fs::File::open(&track).unwrap();
    let mut head = [0; 64];
    file.read_exact(&mut head).unwrap();

    // A broken configuration fails in the command, and the mount keeps its configuration.
    fs::write(config_path, format!("{base_config}views = 3")).unwrap();
    let output = music(&library, &["fs", "reload"]).exits(1).run();
    assert!(output.stdout.contains("InvalidConfigValueError"));
    assert!(mount_dir.join("1. Releases").is_dir());
    // So does a configuration that the mount cannot serve. These two also invalidate the cache,
    // which the mount restores as it keeps its configuration.
    for (broken, error) in [
        (
            "cover_art_stems = [\"art\"]\npath_templates.default.release = \"{{ title\"\n",
            "Invalid path template",
        ),
        ("music_source_dir = \"/nonexistent\"\n#", "not a directory"),
    ] {
        fs::write(config_path, format!("{broken}{base_config}")).unwrap();
        let output = music(&library, &["fs", "reload"]).exits(1).run();
        assert!(output.stdout.contains(error), "{error}: {}", output.stdout);
        assert!(
            retry_for(TIMEOUT, || entries_with(&mount_dir.join("1. Releases"), "I Love").len()
                == 3),
            "timed out waiting for the virtual filesystem to restore the cache"
        );
    }

    // Replace the default views with two custom ones and hide an artist.
    fs::write(
        config_path,
        format!(
            "{base_config}artists_blacklist = [\"BLACKPINK\"]\n\
             [[vfs.views]]\nname = \"Albums\"\nentity = \"release\"\n\
             path_templates.release = \"{{{{ releasetitle }}}}\"\n\
             [[vfs.views]]\nname = \"People\"\nentity = \"artist\"\n"
        ),
    )
    .unwrap();
    music(&library, &["fs", "reload"]).run();
    assert!(
        retry_for(TIMEOUT, || entry_names(&mount_dir) == ["Albums", "People"]),
        "timed out waiting for the virtual filesystem to reload its configuration"
    );
    // The paths of the old configuration go away, including the ones the kernel had cached. The
    // kernel drops its cached entries asynchronously, shortly after the swap. Without the
    // invalidation they would linger for the entry timeout, which is longer than we wait.
    let stale = [
        mount_dir.join("1. Releases"),
        track.clone(),
        mount_dir.join("2. Artists/BLACKPINK"),
    ];
    assert!(
        retry_for(TIMEOUT, || !stale.iter().any(|path| path.exists())),
        "timed out waiting for the old paths to disappear"
    );
    // And the new configuration is served.
    assert_eq!(
        entry_names(&mount_dir.join("Albums")),
        ["!All Tracks", "I Love Blackpink", "I Love Carly", "I Love NewJeans"]
    );
    assert_eq!(entry_names(&mount_dir.join("People")), ["Carly Rae Jepsen", "NewJeans"]);
    // The file opened before the reload is still readable.
    file.seek(SeekFrom::Start(0)).unwrap();
    let mut again = [0; 64];
    file.read_exact(&mut again).unwrap();
    assert_eq!(again, head);
    let mut rest = vec![];
    file.read_to_end(&mut rest).unwrap();
    assert!(!rest.is_empty());
    drop(file);

    // A second reload works too: back to the default views.
    fs::write(config_path, &base_config).unwrap();
    music(&library, &["fs", "reload"]).run();
    assert!(
        retry_for(TIMEOUT, || track.exists() && !mount_dir.join("Albums").exists()),
        "timed out waiting for the virtual filesystem to reload its configuration"
    );
    mount.unmount();
    // The unmounted process is no longer signalled.
    music(&library, &["fs", "reload"]).exits(1).run();
}

/// Add a release with many tracks to the library, for changes above the confirmation threshold.
/// Returns the ID of the release.
fn many_tracks_release(library: &TestLibrary, num_tracks: usize) -> String {
    let release_dir = library.source_dir().join("Many Tracks");
    fs::create_dir(&release_dir).unwrap();
    for i in 0..num_tracks {
        fs::copy(
            testdata().join("Tagger/track2.m4a"),
            release_dir.join(format!("{i:02}.m4a")),
        )
        .unwrap();
    }
    run(library, &["cache", "update"]);
    let releases = json(library, &["releases", "print-all"]);
    let matching: Vec<&Value> = releases
        .as_array()
        .unwrap()
        .iter()
        .filter(|release| release["source_path"] == release_dir.to_str().unwrap())
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0]["tracks"].as_array().unwrap().len(), num_tracks);
    matching[0]["id"].as_str().unwrap().to_owned()
}

#[test]
fn test_confirmation_prompts() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    // An answer that is neither yes nor no is asked for again.
    let output = music(&library, &["releases", "run-rule", rid, "genre/add:Asked Twice"])
        .stdin("maybe\n1\nyes\n")
        .run();
    assert_eq!(output.stdout.matches("Error: invalid input").count(), 2);
    assert!(has_genre(&library, "I Love Blackpink", "Asked Twice"));
    // An empty answer is a yes.
    music(&library, &["releases", "run-rule", rid, "genre/add:Default"])
        .stdin("\n")
        .run();
    assert!(has_genre(&library, "I Love Blackpink", "Default"));
    // The end of the input aborts.
    let output = music(&library, &["releases", "run-rule", rid, "genre/add:Aborted"])
        .exits(1)
        .run();
    assert!(output.stderr.contains("Aborted!"));
    assert!(!has_genre(&library, "I Love Blackpink", "Aborted"));
    // The preview shows the old and the new value of each changed tag.
    let output = run(
        &library,
        &[
            "releases",
            "run-rule",
            "--dry-run",
            rid,
            "releasetitle/replace:Previewed",
            "label/add:YG",
        ],
    );
    assert_eq!(
        output.stdout.lines().take(3).collect::<Vec<_>>(),
        [
            "Test Release 1",
            "      releasetitle: I Love Blackpink -> Previewed",
            "      label: ['A Cool Label'] -> ['A Cool Label', 'YG']",
        ]
    );

    // Above 25 tracks, the number of tracks must be typed out.
    let many = many_tracks_release(&library, 26);
    let prompt = "Write changes to 26 tracks? Enter 26 to confirm (or 'no' to abort):";
    let title = || json(&library, &["releases", "print", &many])["releasetitle"].clone();
    let output = music(
        &library,
        &["releases", "run-rule", &many, "releasetitle/replace:Declined"],
    )
    .stdin("yes\n\nno\n")
    .run();
    assert_eq!(output.stdout.matches(prompt).count(), 3);
    assert_ne!(title(), "Declined");
    let output = music(
        &library,
        &["releases", "run-rule", &many, "releasetitle/replace:Confirmed"],
    )
    .stdin("25\n26\n")
    .run();
    assert_eq!(output.stdout.matches(prompt).count(), 2);
    assert_eq!(title(), "Confirmed");
    let output = music(
        &library,
        &["releases", "run-rule", &many, "releasetitle/replace:Aborted"],
    )
    .stdin("27\n")
    .exits(1)
    .run();
    assert!(output.stderr.contains("Aborted!"));
}

/// An editor that is a shell script, which is passed the file to edit. Returns its path.
fn editor(library: &TestLibrary, name: &str, script: &str) -> String {
    let path = library.dir().join(name);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.into_os_string().into_string().unwrap()
}

#[test]
fn test_edit_in_editor() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    let carly = release(&library, "I Love Carly");
    let carly_id = carly["id"].as_str().unwrap();
    // $VISUAL is preferred to $EDITOR, so drop the one of the person that runs the tests.
    let edit = |args: &[&str], editor: &str| music(&library, args).env("EDITOR", editor).env("VISUAL", "");
    let title = || json(&library, &["releases", "print", rid])["releasetitle"].clone();

    // The editor is passed a TOML file, and what it saves is applied.
    let sed_title = editor(
        &library,
        "sed-title",
        r#"case "$1" in *.toml) sed -i.bak 's/I Love Blackpink/Edited/' "$1";; esac"#,
    );
    edit(&["releases", "edit", rid], &sed_title).run();
    assert_eq!(title(), "Edited");
    // An editor that saves nothing, or the same text, is not an edit.
    let noop = editor(&library, "noop", "true");
    let output = edit(&["releases", "edit", rid], &noop).run();
    assert!(output.stderr.contains("no metadata change detected"));
    let touch = editor(&library, "touch", r#"touch "$1""#);
    let output = edit(&["releases", "edit", rid], &touch).run();
    assert!(output.stderr.contains("no metadata change detected"));
    // An editor that fails is an error, and nothing is applied.
    let fail = editor(&library, "fail", r#"echo broken > "$1"; exit 3"#);
    let output = edit(&["releases", "edit", rid], &fail).exits(1).run();
    assert!(output.stderr.contains("Editing failed"));
    assert_eq!(title(), "Edited");
    // The editor can be a command with arguments, and $VISUAL is preferred to $EDITOR.
    let append = editor(&library, "append", r#"sed -i.bak "s/Edited/Edited $1/" "$2""#);
    music(&library, &["releases", "edit", rid])
        .env("VISUAL", &format!("{append} Twice"))
        .env("EDITOR", "false")
        .run();
    assert_eq!(title(), "Edited Twice");

    // An edit that fails to apply is saved to a file that the edit can be resumed from.
    let break_toml = editor(&library, "break-toml", r#"echo 'lalala' >> "$1""#);
    let output = edit(&["releases", "edit", rid], &break_toml).exits(1).run();
    assert!(output.stdout.contains("ReleaseEditFailedError"));
    let resume_files = entries_with(&library.dir().join("cache"), "failed-release-edit.");
    assert_eq!(resume_files.len(), 1);
    let fix_toml = editor(
        &library,
        "fix-toml",
        r#"sed -i.bak -e '$d' -e 's/Edited Twice/Resumed/' "$1""#,
    );
    edit(
        &["releases", "edit", "--resume", resume_files[0].to_str().unwrap(), rid],
        &fix_toml,
    )
    .run();
    assert_eq!(title(), "Resumed");
    assert!(!resume_files[0].exists());

    // Collages and playlists are edited as one line per entry. Reverse the lines.
    let reverse = editor(
        &library,
        "reverse",
        r#"sed -n '1!G;h;$p' "$1" > "$1.tmp" && cat "$1.tmp" > "$1""#,
    );
    run(&library, &["collages", "create", "Rose Gold"]);
    run(&library, &["collages", "add-release", "Rose Gold", rid]);
    run(
        &library,
        &[
            "collages",
            "add-release",
            "Rose Gold",
            carly["source_path"].as_str().unwrap(),
        ],
    );
    let collage_releases = || strings(&json(&library, &["collages", "print", "Rose Gold"])["releases"], "id");
    edit(&["collages", "edit", "Rose Gold"], &reverse).run();
    assert_eq!(collage_releases(), [carly_id, rid]);
    let output = edit(&["collages", "edit", "Rose Gold"], &noop).run();
    assert!(output.stderr.contains("metadata file not submitted"));
    // Deleting a line removes the entry.
    let first_line = editor(&library, "first-line", r#"sed -i.bak '2,$d' "$1""#);
    edit(&["collages", "edit", "Rose Gold"], &first_line).run();
    assert_eq!(collage_releases(), [carly_id]);

    let mut tracks = strings(&carly["tracks"], "id");
    run(&library, &["playlists", "create", "Lala Lisa"]);
    for track in strings(&carly["tracks"], "source_path") {
        run(&library, &["playlists", "add-track", "Lala Lisa", &track]);
    }
    let playlist = library.source_dir().join("!playlists/Lala Lisa.toml");
    edit(&["playlists", "edit", playlist.to_str().unwrap()], &reverse).run();
    tracks.reverse();
    assert_eq!(
        strings(&json(&library, &["playlists", "print", "Lala Lisa"])["tracks"], "id"),
        tracks
    );
}

#[test]
fn test_edit_print_and_apply() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    let rpath = blackpink["source_path"].as_str().unwrap();
    let carly = release(&library, "I Love Carly");
    let carly_id = carly["id"].as_str().unwrap();
    let title = || json(&library, &["releases", "print", rid])["releasetitle"].clone();
    // The printed text is the one that an editor would have been given.
    let text = run(&library, &["releases", "edit", "--print", rpath]).stdout;
    assert_eq!(
        text.parse::<toml::Table>().unwrap()["title"].as_str(),
        Some("I Love Blackpink")
    );
    // Apply from the standard input, and from a file.
    music(&library, &["releases", "edit", "--apply", "-", rid])
        .stdin(&text.replace("I Love Blackpink", "From Stdin"))
        .run();
    assert_eq!(title(), "From Stdin");
    let editfile = library.dir().join("edit.toml");
    fs::write(&editfile, text.replace("I Love Blackpink", "From File")).unwrap();
    let editfile_arg = editfile.to_str().unwrap();
    run(&library, &["releases", "edit", "-a", editfile_arg, rid]);
    assert_eq!(title(), "From File");
    // Applying the text that is already there is not an edit.
    let output = run(&library, &["releases", "edit", "-a", editfile_arg, rid]);
    assert!(output.stderr.contains("no metadata change detected"));
    // The two options exclude each other, and a file that does not exist is a usage error.
    let output = music(&library, &["releases", "edit", "-p", "-a", editfile_arg, rid])
        .exits(1)
        .run();
    assert!(
        output
            .stdout
            .contains("InvalidEditOptionsError: --print and --apply are mutually exclusive")
    );
    let nonexistent = library.dir().join("nonexistent.toml");
    music(
        &library,
        &["releases", "edit", "-a", nonexistent.to_str().unwrap(), rid],
    )
    .exits(2)
    .run();
    // Text that does not parse fails.
    let output = music(&library, &["releases", "edit", "--apply", "-", rid])
        .stdin("lalala")
        .exits(1)
        .run();
    assert!(output.stdout.contains("ReleaseEditFailedError"));
    assert_eq!(title(), "From File");

    run(&library, &["collages", "create", "Rose Gold"]);
    run(&library, &["collages", "add-release", "Rose Gold", rid]);
    run(
        &library,
        &[
            "collages",
            "add-release",
            "Rose Gold",
            carly["source_path"].as_str().unwrap(),
        ],
    );
    let collage_releases = || strings(&json(&library, &["collages", "print", "Rose Gold"])["releases"], "id");
    let printed_lines = |entity: &str, name: &str| -> Vec<String> {
        run(&library, &[entity, "edit", "--print", name])
            .stdout
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let lines = printed_lines("collages", "Rose Gold");
    assert_eq!(lines.len(), 2);
    let reversed = vec![lines[1].clone(), lines[0].clone()];
    music(&library, &["collages", "edit", "--apply", "-", "Rose Gold"])
        .stdin(&reversed.join("\n"))
        .run();
    assert_eq!(collage_releases(), [carly_id, rid]);
    assert_eq!(printed_lines("collages", "Rose Gold"), reversed);
    // A file with the line endings of Windows applies.
    fs::write(&editfile, format!("{}\r\n", lines.join("\r\n"))).unwrap();
    run(&library, &["collages", "edit", "--apply", editfile_arg, "Rose Gold"]);
    assert_eq!(collage_releases(), [rid, carly_id]);
    music(&library, &["collages", "edit", "--apply", "-", "Rose Gold"])
        .stdin(&reversed.join("\n"))
        .run();
    // A line that is not an entry of the collage is rejected.
    let output = music(&library, &["collages", "edit", "--apply", "-", "Rose Gold"])
        .stdin("lalala\n")
        .exits(1)
        .run();
    assert!(output.stdout.contains("DescriptionMismatchError"));
    let output = music(&library, &["collages", "edit", "-p", "-a", "-", "Rose Gold"])
        .exits(1)
        .run();
    assert!(output.stdout.contains("InvalidEditOptionsError"));
    // Printing a collage that does not exist fails before anything is printed.
    let output = music(&library, &["collages", "edit", "--print", "lalala"])
        .exits(1)
        .run();
    assert!(output.stdout.starts_with("music.collages.CollageDoesNotExistError"));

    let tracks = strings(&carly["tracks"], "id");
    run(&library, &["playlists", "create", "Lala Lisa"]);
    for track in strings(&carly["tracks"], "source_path") {
        run(&library, &["playlists", "add-track", "Lala Lisa", &track]);
    }
    let lines = printed_lines("playlists", "Lala Lisa");
    assert_eq!(lines.len(), 2);
    let editfile = library.dir().join("edit.txt");
    fs::write(&editfile, format!("{}\n", lines[1])).unwrap();
    run(
        &library,
        &["playlists", "edit", "--apply", editfile.to_str().unwrap(), "Lala Lisa"],
    );
    assert_eq!(
        strings(&json(&library, &["playlists", "print", "Lala Lisa"])["tracks"], "id"),
        tracks[1..]
    );
}

#[test]
fn test_argument_resolution() {
    let library = walkthrough_library();
    let source_dir = library.source_dir();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    let track = &blackpink["tracks"][0];
    let track_id = track["id"].as_str().unwrap();
    let track_path = track["source_path"].as_str().unwrap();
    let stdout = |args: &[&str]| music(&library, args).exits(1).run().stdout;
    // A release is addressed by its ID, or by a path to its directory, which may be relative or a
    // symlink.
    let link = library.dir().join("link");
    std::os::unix::fs::symlink(source_dir.join("Test Release 1"), &link).unwrap();
    for arg in [
        rid,
        "source/Test Release 1/",
        "./source/../source/Test Release 1",
        link.to_str().unwrap(),
    ] {
        assert_eq!(json(&library, &["releases", "print", arg])["id"], rid, "{arg}");
    }
    // Any spelling of a UUID is taken as an ID, and IDs are matched as they are written.
    for arg in [
        rid.to_uppercase(),
        rid.replace('-', ""),
        format!("{{{rid}}}"),
        format!("urn:uuid:{rid}"),
    ] {
        assert_eq!(
            stdout(&["releases", "print", &arg]),
            format!("music.releases.ReleaseDoesNotExistError: Release {arg} does not exist\n")
        );
    }
    // Anything else is rejected: a directory that is not a release, a file, and a name.
    for arg in [
        source_dir.to_str().unwrap(),
        track_path,
        "I Love Blackpink",
        &rid[..rid.len() - 1],
    ] {
        assert!(
            stdout(&["releases", "print", arg]).starts_with(&format!(
                "music.cli.InvalidReleaseArgError: {arg} is not a valid release argument."
            )),
            "{arg}"
        );
    }
    // A well-formed ID that no release has is not found.
    let missing = "00000000-0000-0000-0000-000000000000";
    assert_eq!(
        stdout(&["releases", "print", missing]),
        format!("music.releases.ReleaseDoesNotExistError: Release {missing} does not exist\n")
    );
    // A copy of a release directory has the same ID. The cache ignores it, and so do we.
    let copy = source_dir.join("Zopy");
    copy_dir(&source_dir.join("Test Release 1"), &copy);
    run(&library, &["cache", "update"]);
    assert!(
        stdout(&["releases", "print", copy.to_str().unwrap()]).starts_with(&format!(
            "music.cli.DuplicateReleaseArgError: {} is a duplicate of the release at",
            copy.display()
        ))
    );
    let original = source_dir.join("Test Release 1");
    assert_eq!(
        json(&library, &["releases", "print", original.to_str().unwrap()])["id"],
        rid
    );
    fs::remove_dir_all(&copy).unwrap();

    // A track is addressed by its ID or by the path of its file.
    let relative = track_path.replace(library.dir().to_str().unwrap(), ".");
    assert_eq!(json(&library, &["tracks", "print", &relative])["id"], track_id);
    for arg in [
        source_dir.to_str().unwrap(),
        library.config_path.to_str().unwrap(),
        "nonexistent.m4a",
        "Track 1",
    ] {
        assert!(
            stdout(&["tracks", "print", arg]).starts_with(&format!(
                "music.cli.InvalidTrackArgError: {arg} is not a valid track argument."
            )),
            "{arg}"
        );
    }
    assert_eq!(
        stdout(&["tracks", "print", missing]),
        format!("music.tracks.TrackDoesNotExistError: Track {missing} does not exist\n")
    );

    // A collage or playlist is addressed by its name or by the path of its file. A name with
    // characters outside of ASCII is found in either normalization form.
    let nfc: String = "Rosé".nfc().collect();
    let nfd: String = "Rosé".nfd().collect();
    let collage_path = source_dir.join(format!("!collages/{nfc}.toml"));
    run(&library, &["collages", "create", &nfc]);
    run(
        &library,
        &["collages", "add-release", &format!("source/!collages/{nfc}.toml"), rid],
    );
    for arg in [nfc.as_str(), nfd.as_str(), collage_path.to_str().unwrap()] {
        let collage = json(&library, &["collages", "print", arg]);
        assert_eq!(collage["name"], nfc.as_str(), "{arg}");
        assert_eq!(strings(&collage["releases"], "id"), [rid], "{arg}");
    }
    // Other paths are taken as names.
    assert!(stdout(&["collages", "print", original.to_str().unwrap()]).contains("CollageDoesNotExistError"));
    let playlist_path = source_dir.join(format!("!playlists/{nfc}.toml"));
    run(&library, &["playlists", "create", &nfc]);
    run(
        &library,
        &["playlists", "add-track", playlist_path.to_str().unwrap(), track_path],
    );
    assert_eq!(
        strings(&json(&library, &["playlists", "print", &nfd])["tracks"], "id"),
        [track_id]
    );
    assert!(stdout(&["playlists", "print", collage_path.to_str().unwrap()]).contains("PlaylistDoesNotExistError"));
}

/// A command line that does not parse exits with status code 2, and says why on standard error.
#[test]
fn test_usage_errors() {
    let library = walkthrough_library();
    let command_lines: [&[&str]; 18] = [
        &[],
        &["lalala"],
        &["--lalala", "version"],
        &["version", "extra"],
        &["releases"],
        &["releases", "lalala"],
        &["releases", "print"],
        &["releases", "print", "a", "b"],
        &["releases", "print", "--lalala", "a"],
        &["releases", "set-rating", "a", "five"],
        &["releases", "set-cover", "a"],
        &["releases", "edit", "a", "--resume"],
        &["collages", "rename", "a"],
        &["playlists", "add-track", "a"],
        &["rules", "run"],
        &["rules", "run", "m", "a", "--ignore"],
        &["config", "generate-completion", "powershell"],
        &["cache", "update", "--foreground"],
    ];
    for args in command_lines {
        let output = music(&library, args).exits(2).run();
        assert_eq!(output.stdout, "", "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
        assert!(!output.stderr.contains("panicked"), "{args:?}");
    }
}

#[test]
fn test_help() {
    let library = walkthrough_library();
    let command_lines: [&[&str]; 4] = [
        &["--help"],
        &["releases", "--help"],
        &["rules", "run", "--help"],
        &["reflush", "--help"],
    ];
    for args in command_lines {
        let output = run(&library, args);
        assert!(output.stdout.contains("Usage:"), "{args:?}");
        assert_eq!(output.stderr, "", "{args:?}");
    }
    assert!(
        run(&library, &["rules", "--help"])
            .stdout
            .contains("Run an ad hoc rule")
    );
    let help = run(&library, &["reflush", "--help"]).stdout;
    for option in ["--rename", "--no-rename", "--extract-covers", "--no-extract-covers"] {
        assert!(help.contains(option), "{option}");
    }
}

/// An error that is not one of the expected errors exits with status code 1, on standard error.
#[test]
fn test_unexpected_error() {
    let library = walkthrough_library();
    let nonexistent = library.dir().join("nonexistent.m4a");
    let output = music(&library, &["releases", "create-single", nonexistent.to_str().unwrap()])
        .exits(1)
        .run();
    assert_eq!(output.stdout, "");
    assert!(output.stderr.contains("nonexistent.m4a"));
}

#[test]
fn test_logging() {
    let library = walkthrough_library();
    let blackpink = release(&library, "I Love Blackpink");
    let rid = blackpink["id"].as_str().unwrap();
    // Logs are written to standard error, so that they do not mix with the output. Debug logs are
    // only written if asked for.
    let output = run(
        &library,
        &["rules", "run", "--yes", "releasetitle:lalala", "genre/add:x"],
    );
    assert_eq!(output.stdout, "");
    let line = regex::Regex::new(r"^\[\d\d:\d\d:\d\d\] INFO: No matching tracks found\n$").unwrap();
    assert!(line.is_match(&output.stderr), "{}", output.stderr);
    let output = run(&library, &["rules", "run", "releasetitle:lalala"]);
    assert!(output.stderr.ends_with("INFO: No-Op: No actions passed\n"));
    let output = run(&library, &["--verbose", "releases", "print", rid]);
    assert_eq!(output.json()["id"], rid);
    assert!(
        output
            .stderr
            .contains(&format!("DEBUG: Treating release argument {rid} as UUID"))
    );
    assert!(!run(&library, &["releases", "print", rid]).stderr.contains("DEBUG"));
}

#[test]
fn test_completion() {
    let library = walkthrough_library();
    for shell in ["bash", "zsh", "fish"] {
        let script = run(&library, &["config", "generate-completion", shell]).stdout;
        assert!(script.contains("music"), "{shell}");
        // The script is what the program prints when it is asked for it through the environment,
        // which is what shells are set up to do. That does not read the configuration file.
        let output = music_with_config(Path::new("/nonexistent.toml"), library.dir(), &[])
            .env("_MUSIC_COMPLETE", &format!("{shell}_source"))
            .run();
        assert_eq!(output.stdout, script, "{shell}");
        // The script is one that the shell can read.
        if shell == "bash" {
            let mut bash = std::process::Command::new("bash")
                .arg("-n")
                .stdin(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            bash.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
            let checked = bash.wait_with_output().unwrap();
            assert!(checked.status.success());
            assert_eq!(String::from_utf8(checked.stderr).unwrap(), "");
        }
    }
}

fn is_running(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

#[test]
fn test_cache_watch_unwatch() {
    let library = walkthrough_library();
    let pid_path = library.dir().join("cache/watchdog.pid");
    // Without a watchdog, there is nothing to stop.
    music(&library, &["cache", "unwatch"]).exits(1).run();
    // The watch command leaves a daemon behind, and returns immediately.
    music(&library, &["cache", "watch"]).run_daemon();
    let pid: i32 = fs::read_to_string(&pid_path).unwrap().trim().parse().unwrap();
    let watched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(is_running(pid));
        // A second watchdog is refused.
        let output = music(&library, &["cache", "watch"]).exits(1).run();
        assert!(output.stdout.contains("DaemonAlreadyRunningError"));
        // The watchdog picks up a new release.
        copy_dir(&testdata().join("Tagger"), &library.source_dir().join("Tagger"));
        // The command returns before the daemon is listening, and the daemon hears of no change
        // from before that, so keep changing the release until the daemon notices.
        let nudge = library.source_dir().join("Tagger/nudge.file");
        assert!(
            retry_for(TIMEOUT, || {
                if count(&library, &["releases", "print-all"]) == 4 {
                    return true;
                }
                let _ = fs::remove_file(&nudge);
                fs::write(&nudge, "").unwrap();
                false
            }),
            "timed out waiting for the watchdog to update the cache"
        );
    }));
    // Stop the watchdog whether or not the checks passed.
    let unwatch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&library, &["cache", "unwatch"])));
    if let Err(panic) = watched {
        std::panic::resume_unwind(panic);
    }
    unwatch.unwrap();
    assert!(!pid_path.exists());
    assert!(
        retry_for(TIMEOUT, || !is_running(pid)),
        "timed out waiting for the watchdog to stop"
    );
    music(&library, &["cache", "unwatch"]).exits(1).run();
}

/// Without `--config`, the configuration file and the cache are in the directories of the user.
#[test]
fn test_default_paths() {
    let library = TestLibrary::empty();
    let home = library.dir().join("home");
    let (config_home, cache_home) = if cfg!(target_os = "macos") {
        (
            home.join("Library/Application Support/music"),
            home.join("Library/Caches/music"),
        )
    } else {
        (home.join("config/music"), home.join("cache/music"))
    };
    fs::create_dir_all(&config_home).unwrap();
    fs::create_dir(home.join(".music-src")).unwrap();
    copy_dir(
        &testdata().join("Test Release 1"),
        &home.join(".music-src/Test Release 1"),
    );
    fs::write(
        config_home.join("config.toml"),
        "music_source_dir = \"~/.music-src\"\nvfs.mount_dir = \"~/music\"\n",
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_music"))
        .args(["cache", "update"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        entry_names(&cache_home).first().map(String::as_str),
        Some("cache.sqlite3")
    );
    // The release in the default source directory was cached.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_music"))
        .args(["releases", "print-all"])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .output()
        .unwrap();
    let releases: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        strings(&releases, "source_path"),
        [home.join(".music-src/Test Release 1").to_str().unwrap()]
    );
}
