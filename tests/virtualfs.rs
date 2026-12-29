//! Tests of the virtual filesystem, which mount it with `music fs mount` and use it through plain
//! filesystem calls, as a user would.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use music::audiotags::AudioTags;
use music::cache::{connect, list_collages, list_playlists, update_cache};
use music::collages::add_release_to_collage;
use music::common::{Artist, ArtistMapping};
use music::testing::{TestLibrary, retry_for};
use music::virtualfs::{FsError, VirtualFS};
use unicode_normalization::UnicodeNormalization;

use crate::common::{TIMEOUT, entry_names, mount};

/// Longer than the attributes that the kernel caches from a listing of a directory live.
const ATTRIBUTE_TIMEOUT: Duration = Duration::from_millis(1100);

/// The directory of every track of a view.
const ALL_TRACKS: &str = "!All Tracks";

const R1_VNAME: &str = "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]";
const R2_VNAME: &str = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 [NEW]";
const R3_VNAME: &str = "Unknown Artists - 2021. Release 3";
const R4_VNAME: &str = "Unknown Artists - 2021. Release 4";

/// Read the start of a file. The files of the seeded library are empty, so that the read succeeds
/// is all there is to check.
fn read_head(path: &Path) {
    let mut head = Vec::new();
    let file = fs::File::open(path).unwrap_or_else(|e| panic!("cannot open {}: {e}", path.display()));
    file.take(256)
        .read_to_end(&mut head)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
}

/// Assert on what is at each path of a mount: a directory (`/` at the end), a file that can be
/// read, or nothing (`!` at the start).
fn assert_paths(root: &Path, paths: &[&str]) {
    for path in paths {
        if let Some(missing) = path.strip_prefix('!') {
            assert!(!root.join(missing).exists(), "{missing} exists");
        } else if let Some(dir) = path.strip_suffix('/') {
            assert!(root.join(dir).is_dir(), "{dir} is not a directory");
        } else {
            assert!(root.join(path).is_file(), "{path} is not a file");
            read_head(&root.join(path));
        }
    }
}

/// The virtual filesystem applies a write when it handles the FUSE release of the written file.
/// The kernel sends that release asynchronously: the close returns to the writer before the
/// virtual filesystem has handled it. So poll for the effects of a write instead of reading them
/// back right after the close.
fn wait_for_release(applied: impl FnMut() -> bool) {
    assert!(
        retry_for(TIMEOUT, applied),
        "timed out waiting for the virtual filesystem to apply a write"
    );
}

/// The names of the entries of a directory of a mount.
fn ls(root: &Path, dir: &str) -> BTreeSet<String> {
    entry_names(&root.join(dir)).into_iter().collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn execute_batch(library: &TestLibrary, sql: &str) {
    connect(&library.config).unwrap().execute_batch(sql).unwrap();
}

#[test]
fn test_reads() {
    let library = TestLibrary::seeded();
    let Some(_mount) = mount(&library) else { return };
    let r2_track = "01. Track 1 (feat. Conductor Woman).m4a";
    let paths = [
        "!lalala".to_owned(),
        "1. Releases/".to_owned(),
        format!("1. Releases/{R1_VNAME}/"),
        "!1. Releases/lalala".to_owned(),
        format!("1. Releases/{R1_VNAME}/01. Track 1.m4a"),
        format!("!1. Releases/{R1_VNAME}/lala.m4a"),
        format!("1. Releases/{R2_VNAME}/cover.jpg"),
        format!("!1. Releases/{R1_VNAME}/cover.jpg"),
        format!("!1. Releases/{R2_VNAME}/cover.png"),
        format!("1. Releases/{R2_VNAME}/.rose.r2.toml"),
        "1. Releases - Favorites/".to_owned(),
        format!("1. Releases - Favorites/{R1_VNAME}/"),
        format!("!1. Releases - Favorites/{R2_VNAME}"),
        format!("!1. Releases - Favorites/{R3_VNAME}"),
        format!("1. Releases - Favorites/{R1_VNAME}/01. Track 1.m4a"),
        format!("!1. Releases - Favorites/{R1_VNAME}/lalala"),
        "1. Releases - New/".to_owned(),
        format!("1. Releases - New/{R2_VNAME}/"),
        format!("!1. Releases - New/{R3_VNAME}"),
        format!("1. Releases - New/{R2_VNAME}/{r2_track}"),
        format!("!1. Releases - New/{R2_VNAME}/lalala"),
        "1. Releases - Added On/".to_owned(),
        format!("1. Releases - Added On/[0000-01-01] {R2_VNAME}/"),
        format!("!1. Releases - Added On/{R2_VNAME}"),
        format!("1. Releases - Added On/[0000-01-01] {R2_VNAME}/{r2_track}"),
        format!("!1. Releases - Added On/{R2_VNAME}/lalala"),
        "1. Releases - Released On/".to_owned(),
        format!("1. Releases - Released On/[2019] {R2_VNAME}/"),
        format!("!1. Releases - Released On/{R2_VNAME}"),
        format!("1. Releases - Released On/[2019] {R2_VNAME}/{r2_track}"),
        format!("!1. Releases - Released On/{R2_VNAME}/lalala"),
        "2. Artists/".to_owned(),
        "2. Artists/Bass Man/".to_owned(),
        "!2. Artists/lalala".to_owned(),
        format!("2. Artists/Bass Man/{R1_VNAME}/"),
        "!2. Artists/Bass Man/lalala".to_owned(),
        format!("2. Artists/Bass Man/{R1_VNAME}/01. Track 1.m4a"),
        format!("!2. Artists/Bass Man/{R1_VNAME}/lalala.m4a"),
        "3. Genres/".to_owned(),
        "3. Genres/Techno/".to_owned(),
        "!3. Genres/lalala".to_owned(),
        format!("3. Genres/Techno/{R1_VNAME}/"),
        "!3. Genres/Techno/lalala".to_owned(),
        format!("3. Genres/Techno/{R1_VNAME}/01. Track 1.m4a"),
        format!("!3. Genres/Techno/{R1_VNAME}/lalala.m4a"),
        "4. Descriptors/".to_owned(),
        "4. Descriptors/Warm/".to_owned(),
        "!4. Descriptors/lalala".to_owned(),
        format!("4. Descriptors/Warm/{R1_VNAME}/"),
        "!4. Descriptors/Warm/lalala".to_owned(),
        format!("4. Descriptors/Warm/{R1_VNAME}/01. Track 1.m4a"),
        format!("!4. Descriptors/Warm/{R1_VNAME}/lalala.m4a"),
        "5. Labels/".to_owned(),
        "5. Labels/Silk Music/".to_owned(),
        "!5. Labels/lalala".to_owned(),
        format!("5. Labels/Silk Music/{R1_VNAME}/"),
        "!5. Labels/Silk Music/lalala".to_owned(),
        format!("5. Labels/Silk Music/{R1_VNAME}/01. Track 1.m4a"),
        format!("!5. Labels/Silk Music/{R1_VNAME}/lalala"),
        "6. Loose Tracks/".to_owned(),
        format!("6. Loose Tracks/{R4_VNAME}/"),
        format!("!6. Loose Tracks/{R1_VNAME}"),
        format!("!6. Loose Tracks/{R2_VNAME}"),
        format!("!6. Loose Tracks/{R3_VNAME}"),
        format!("6. Loose Tracks/{R4_VNAME}/01. Track 1.m4a"),
        format!("!6. Loose Tracks/{R4_VNAME}/lalala"),
        "7. Collages/".to_owned(),
        "7. Collages/Rose Gold/".to_owned(),
        "7. Collages/Ruby Red/".to_owned(),
        "!7. Collages/lalala".to_owned(),
        format!("7. Collages/Rose Gold/1. {R1_VNAME}/"),
        "!7. Collages/Rose Gold/lalala".to_owned(),
        format!("7. Collages/Rose Gold/1. {R1_VNAME}/01. Track 1.m4a"),
        format!("!7. Collages/Rose Gold/1. {R1_VNAME}/lalala"),
        "8. Playlists/".to_owned(),
        "8. Playlists/Lala Lisa/".to_owned(),
        "8. Playlists/Turtle Rabbit/".to_owned(),
        "!8. Playlists/lalala".to_owned(),
        "8. Playlists/Lala Lisa/1. Techno Man & Bass Man - Track 1.m4a".to_owned(),
        "8. Playlists/Lala Lisa/cover.jpg".to_owned(),
        "!8. Playlists/Turtle Rabbit/1. Techno Man & Bass Man - Track 1.m4a".to_owned(),
        "!8. Playlists/Lala Lisa/lalala".to_owned(),
    ];
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    assert_paths(&library.mount_dir(), &paths);
}

#[test]
fn test_reads_all_tracks() {
    let library = TestLibrary::seeded();
    let Some(_mount) = mount(&library) else { return };
    let r1_track = "Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a";
    let r2_track = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 - Track 1.m4a";
    let r4_track = "Unknown Artists - 2021. Release 4 - Track 1.m4a";
    let mut paths = vec![];
    // The directory of each view, the tracks that it has, and the tracks that it does not have.
    let views: [(&str, &[&str], &[&str]); 11] = [
        ("1. Releases", &[r1_track, r4_track], &[]),
        ("1. Releases - Favorites", &[r1_track], &[r2_track]),
        ("1. Releases - New", &[r2_track], &[]),
        ("1. Releases - Released On", &[r1_track], &[]),
        ("1. Releases - Added On", &[r1_track], &[]),
        ("2. Artists/Bass Man", &[r1_track], &[]),
        ("3. Genres/Techno", &[r1_track], &[]),
        ("4. Descriptors/Warm", &[r1_track], &[]),
        ("5. Labels/Silk Music", &[r1_track], &[]),
        ("6. Loose Tracks", &[r4_track], &[r1_track]),
        ("7. Collages/Rose Gold", &[r1_track], &[]),
    ];
    for (view, present, missing) in views {
        paths.push(format!("{view}/{ALL_TRACKS}/"));
        paths.extend(present.iter().map(|track| format!("{view}/{ALL_TRACKS}/{track}")));
        paths.extend(missing.iter().map(|track| format!("!{view}/{ALL_TRACKS}/{track}")));
    }
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    assert_paths(&library.mount_dir(), &paths);
}

#[test]
fn test_custom_views() {
    let mut library = TestLibrary::seeded();
    let views: [(&str, &str, Option<&str>); 18] = [
        // `/bin` is a symlink on most hosts, which must not affect the paths in the mount.
        ("bin", "release", Some("genre:^Techno$")),
        ("Second Tracks", "release", Some("'tracktitle:^Track 2$'")),
        ("Loose", "release", Some("releasetype:^loosetrack$")),
        ("Guest Tracks", "track", Some("trackartist[guest]:Conductor")),
        ("Guest Artists", "artist", Some("trackartist[guest]:Conductor")),
        ("Favorite Artists", "artist", Some("favorite:^true$")),
        ("Second Genres", "genre", Some("'tracktitle:^Track 2$'")),
        ("New Labels", "label", Some("new:^true$")),
        ("My Collages", "collage", None),
        ("My Playlists", "playlist", None),
        ("Rose Gold", "release", Some("'collage:^Rose Gold$'")),
        ("Ruby Red", "release", Some("'collage:^Ruby Red$'")),
        ("Red", "release", Some("collage,releasetitle:R")),
        ("Lala Lisa", "track", Some("'playlist:^Lala Lisa$'")),
        ("Techno Or Wet", "release", Some("genre:^Techno$ or descriptor:^Wet$")),
        (
            "Not Techno",
            "release",
            Some("not genre:^Techno$ and not (releasetitle:lalala or descriptor:^Wet$)"),
        ),
        (
            "Not Techno Tracks",
            "track",
            Some("not genre:^Techno$ and not 'tracktitle:^Track 2$'"),
        ),
        // Shells probe for files with this name, which we ignore inside of the views.
        ("HEAD", "playlist", None),
    ];
    let mut vfs = "genres_blacklist = [\"Deep House\"]\nhide_labels_with_only_new_releases = true\n".to_owned();
    for (name, entity, matcher) in views {
        vfs += &format!("[[vfs.views]]\nname = \"{name}\"\nentity = \"{entity}\"\n");
        if let Some(matcher) = matcher {
            vfs += &format!("matcher = \"{matcher}\"\n");
        }
    }
    library.configure(
        "artist_aliases = [{ artist = \"Violin Woman\", aliases = [\"Bass Man\"] }]\n",
        &vfs,
    );
    let r1_track1 = "Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a";
    let r1_track2 = "Techno Man & Bass Man - 2023. Release 1 - Track 2.m4a";
    let r2_track1 = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 - Track 1.m4a";
    let r4_track1 = "Unknown Artists - 2021. Release 4 - Track 1.m4a";
    let r1_files = set(&["01. Track 1.m4a", "02. Track 2.m4a", ".rose.r1.toml"]);
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    let ls = |dir: &str| ls(&root, dir);
    let all_tracks = |dir: &str| ls(&format!("{dir}/{ALL_TRACKS}"));

    // The configured views replace the default views.
    assert_eq!(ls(""), views.iter().map(|view| view.0.to_owned()).collect());
    assert!(!root.join("1. Releases").exists());
    assert_eq!(ls("HEAD"), set(&["Lala Lisa", "Turtle Rabbit"]));

    // Release views, with a release matcher and a track matcher. A release is shown in full if
    // one of its tracks matches, but `!All Tracks` contains only the matching tracks.
    assert_eq!(ls("bin"), set(&[ALL_TRACKS, R1_VNAME]));
    assert_eq!(all_tracks("bin"), set(&[r1_track1, r1_track2]));
    assert_eq!(ls(&format!("bin/{R1_VNAME}")), r1_files);
    assert!(root.join("bin").join(R1_VNAME).join("01. Track 1.m4a").is_file());
    assert!(!root.join("bin").join(R2_VNAME).exists());
    assert_eq!(ls("Second Tracks"), set(&[ALL_TRACKS, R1_VNAME]));
    assert_eq!(all_tracks("Second Tracks"), set(&[r1_track2]));
    assert_eq!(ls(&format!("Second Tracks/{R1_VNAME}")), r1_files);
    // Loose tracks are only listed as releases if the matcher selects them.
    assert_eq!(ls("Loose"), set(&[ALL_TRACKS, R4_VNAME]));
    assert_eq!(all_tracks("Loose"), set(&[r4_track1]));
    // Matchers can be combined with boolean logic. A negated matcher does not select loose tracks.
    assert_eq!(ls("Techno Or Wet"), set(&[ALL_TRACKS, R1_VNAME, R2_VNAME]));
    assert_eq!(all_tracks("Techno Or Wet"), set(&[r1_track1, r1_track2, r2_track1]));
    assert!(!ls("Not Techno").contains(R4_VNAME));
    assert!(all_tracks("Not Techno").contains(r4_track1));
    assert!(ls("Not Techno").is_disjoint(&set(&[R1_VNAME, R2_VNAME])));
    assert!(ls("Not Techno Tracks").is_disjoint(&set(&[r1_track1, r1_track2])));
    assert!(ls("Not Techno Tracks").is_superset(&set(&[r2_track1, r4_track1])));

    // Track view.
    assert_eq!(ls("Guest Tracks"), set(&[r2_track1]));
    assert_eq!(fs::read(root.join("Guest Tracks").join(r2_track1)).unwrap(), b"");
    assert!(!root.join("Guest Tracks").join(r1_track1).exists());

    // Artist, genre, and label views only contain the entities with a match, and only the
    // matching releases of those.
    assert_eq!(ls("Guest Artists"), set(&["Violin Woman", "Conductor Woman"]));
    assert_eq!(ls("Guest Artists/Violin Woman"), set(&[ALL_TRACKS, R2_VNAME]));
    assert_eq!(all_tracks("Guest Artists/Violin Woman"), set(&[r2_track1]));
    assert!(!root.join("Guest Artists/Techno Man").exists());
    // The release of an alias counts for the main artist.
    assert_eq!(ls("Favorite Artists"), set(&["Techno Man", "Bass Man", "Violin Woman"]));
    assert_eq!(ls("Favorite Artists/Violin Woman"), set(&[ALL_TRACKS, R1_VNAME]));
    assert_eq!(
        all_tracks("Favorite Artists/Violin Woman"),
        set(&[r1_track1, r1_track2])
    );
    assert!(
        root.join("Favorite Artists/Violin Woman")
            .join(ALL_TRACKS)
            .join(r1_track1)
            .is_file()
    );
    // Resolved by the views above, but still not in this one.
    assert!(!root.join("Favorite Artists/Conductor Woman").exists());
    assert!(ls("Second Genres").is_superset(&set(&["Techno", "House", "Electronic"])));
    assert!(ls("Second Genres").is_disjoint(&set(&["Deep House", "Modern Classical"])));
    assert_eq!(ls("Second Genres/House"), set(&[ALL_TRACKS, R1_VNAME]));
    assert_eq!(all_tracks("Second Genres/House"), set(&[r1_track2]));
    assert_eq!(ls("New Labels"), set(&["Native State"]));

    // Collage and playlist views list all of them, and are editable.
    assert_eq!(ls("My Collages"), set(&["Rose Gold", "Ruby Red"]));
    assert_eq!(
        ls("My Collages/Rose Gold"),
        set(&[ALL_TRACKS, &format!("1. {R1_VNAME}"), &format!("2. {R2_VNAME}")])
    );
    assert_eq!(ls("My Playlists"), set(&["Lala Lisa", "Turtle Rabbit"]));
    // A single collage or playlist as a view. A loose track is listed if it is in the collage.
    assert_eq!(ls("Rose Gold"), set(&[ALL_TRACKS, R1_VNAME, R2_VNAME]));
    assert_eq!(ls("Ruby Red"), set(&[ALL_TRACKS]));
    assert!(!ls("Red").contains(R4_VNAME));
    add_release_to_collage(&library.config, "Ruby Red", "r4").unwrap();
    assert_eq!(ls("Ruby Red"), set(&[ALL_TRACKS, R4_VNAME]));
    assert!(ls("Red").contains(R4_VNAME));
    assert_eq!(ls("Lala Lisa"), set(&[r1_track1, r2_track1]));
    fs::create_dir(root.join("My Playlists/New Tee")).unwrap();
    assert!(library.source_dir().join("!playlists/New Tee.toml").is_file());
}

/// Every file listed in `!All Tracks` must be readable, however the track relates to the entity.
#[test]
fn test_all_tracks_of_aliases_and_guests() {
    let mut library = TestLibrary::seeded();
    library.configure(
        "label_aliases = [{ label = \"Native State\", aliases = [\"Silk Music\"] }]\n",
        "",
    );
    execute_batch(
        &library,
        "UPDATE releases_artists SET artist = 'AC/DC' WHERE artist = 'Violin Woman';
         INSERT INTO tracks_artists VALUES ('t1', 'AC/DC', 'guest', 3);",
    );
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    for (dir, count) in [("2. Artists/AC_DC", 2), ("5. Labels/Native State", 3)] {
        let all_tracks = root.join(dir).join(ALL_TRACKS);
        let files = entry_names(&all_tracks);
        assert_eq!(files.len(), count, "{dir}");
        // Wait for the short-lived attributes from the listing to expire.
        std::thread::sleep(ATTRIBUTE_TIMEOUT);
        for file in files {
            assert_eq!(fs::read(all_tracks.join(&file)).unwrap(), b"", "{dir}/{file}");
        }
    }
}

#[test]
fn test_all_tracks_drops_tracks_that_stop_matching() {
    let library = TestLibrary::seeded();
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    let first = |dir: &str| -> PathBuf {
        let all_tracks = root.join(dir).join(ALL_TRACKS);
        all_tracks.join(&entry_names(&all_tracks)[0])
    };
    let favorite = first("1. Releases - Favorites");
    let label = first("5. Labels/Silk Music");
    execute_batch(
        &library,
        "UPDATE releases SET favorite = false;
         UPDATE releases_labels SET label = 'Native State' WHERE label = 'Silk Music';
         INSERT INTO releases_labels VALUES ('r3', 'Silk Music', 1);",
    );
    // Wait for the short-lived attributes from the listing to expire. We cannot poll, because the
    // kernel remembers a file that it finds for much longer.
    std::thread::sleep(ATTRIBUTE_TIMEOUT);
    assert!(!favorite.exists());
    assert!(!label.exists());
}

/// Names that are the same once sanitized must resolve to the one that is listed in the view.
#[test]
fn test_colliding_names_in_different_views() {
    let mut library = TestLibrary::seeded();
    library.configure(
        "",
        "[[vfs.views]]\nname = \"One\"\nentity = \"artist\"\nmatcher = \"'releasetitle:^Release 1$'\"\n\
         [[vfs.views]]\nname = \"Two\"\nentity = \"artist\"\nmatcher = \"'releasetitle:^Release 2$'\"\n",
    );
    execute_batch(
        &library,
        "UPDATE releases_artists SET artist = 'AC/DC' WHERE artist = 'Techno Man';
         UPDATE releases_artists SET artist = 'AC_DC' WHERE artist = 'Violin Woman';",
    );
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    for view in ["One", "Two"] {
        assert!(ls(&root, view).contains("AC_DC"), "{view}");
    }
    for (view, title) in [("One", "Release 1"), ("Two", "Release 2")] {
        let mut releases = ls(&root, &format!("{view}/AC_DC"));
        releases.remove(ALL_TRACKS);
        assert_eq!(releases.len(), 1, "{view}");
        assert!(releases.first().unwrap().contains(title), "{view}");
    }
}

/// Files can be written, and the cache updates in response.
#[test]
fn test_write_files() {
    let library = TestLibrary::new();
    let release_dir = library
        .mount_dir()
        .join("1. Releases/BLACKPINK - 1990. I Love Blackpink [NEW]");
    let path = release_dir.join("01. Track 1.m4a");
    let Some(_mount) = mount(&library) else { return };
    let mut tags = AudioTags::from_file(&path).unwrap();
    assert_eq!(tags.tracktitle.as_deref(), Some("Track 1"));
    tags.tracktitle = Some("Hahahaha!!".to_owned());
    tags.flush(library.config.write_parent_genres, true).unwrap();
    // The file is renamed after the cache update. The old path still resolves for a grace period,
    // but is no longer listed.
    let files = || ls(&release_dir, "");
    wait_for_release(|| files().contains("01. Hahahaha!!.m4a"));
    assert!(!files().contains("01. Track 1.m4a"));
    let path = release_dir.join("01. Hahahaha!!.m4a");
    assert!(path.is_file());
    assert_eq!(
        AudioTags::from_file(&path).unwrap().tracktitle.as_deref(),
        Some("Hahahaha!!")
    );
}

/// Copy with `cp`, which is the tool that a user copies with.
fn cp(flags: &str, from: &Path, to: &Path) {
    let status = Command::new("cp").arg(flags).arg(from).arg(to).status().unwrap();
    assert!(status.success(), "cp {flags} {} {}", from.display(), to.display());
}

#[test]
fn test_collage_actions() {
    let library = TestLibrary::seeded();
    let root = library.mount_dir();
    let collages = library.source_dir().join("!collages");
    let Some(_mount) = mount(&library) else { return };
    // Create collage.
    fs::create_dir(root.join("7. Collages/New Tee")).unwrap();
    assert!(collages.join("New Tee.toml").is_file());
    // Rename collage.
    fs::rename(root.join("7. Collages/New Tee"), root.join("7. Collages/New Jeans")).unwrap();
    assert!(collages.join("New Jeans.toml").is_file());
    assert!(!collages.join("New Tee.toml").exists());
    // Add release to collage.
    let collage_dir = root.join("7. Collages/New Jeans");
    let release_dir = collage_dir.join(format!("1. {R1_VNAME}"));
    cp("-rp", &root.join("1. Releases").join(R1_VNAME), &release_dir);
    assert!(release_dir.is_dir());
    assert!(release_dir.join("01. Track 1.m4a").is_file());
    let collage = || fs::read_to_string(collages.join("New Jeans.toml")).unwrap();
    assert!(collage().contains("r1"));
    // Delete release from collage. The directory still resolves for a grace period.
    fs::remove_dir(&release_dir).unwrap();
    assert!(release_dir.exists());
    assert!(!ls(&collage_dir, "").contains(&format!("1. {R1_VNAME}")));
    assert!(!collage().contains("r1"));
    // Delete collage.
    fs::remove_dir(&collage_dir).unwrap();
    assert!(!collages.join("New Jeans.toml").exists());
}

/// A release can be added to a collage from any view, whatever the name of the new directory.
#[test]
fn test_add_collage_release_with_any_dirname() {
    let library = TestLibrary::seeded();
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    cp(
        "-r",
        &root.join("1. Releases").join(R1_VNAME),
        &root.join("7. Collages/Ruby Red/LALA HAHA"),
    );
    let release_dir = root.join("7. Collages/Ruby Red").join(format!("1. {R1_VNAME}"));
    assert!(release_dir.is_dir());
    assert!(release_dir.join(".rose.r1.toml").is_file());
}

#[test]
fn test_playlist_actions() {
    let library = TestLibrary::new();
    let root = library.mount_dir();
    let playlists = library.source_dir().join("!playlists");
    let release_dir = root.join("1. Releases/BLACKPINK - 1990. I Love Blackpink [NEW]");
    let filename = "01. Track 1.m4a";
    let Some(_mount) = mount(&library) else { return };
    // Create playlist.
    fs::create_dir(root.join("8. Playlists/New Tee")).unwrap();
    assert!(playlists.join("New Tee.toml").is_file());
    // Rename playlist.
    let playlist_dir = root.join("8. Playlists/New Jeans");
    fs::rename(root.join("8. Playlists/New Tee"), &playlist_dir).unwrap();
    assert!(playlists.join("New Jeans.toml").is_file());
    assert!(!playlists.join("New Tee.toml").exists());
    // Add track to playlist. A plain copy stops after it closes the file, but `cp -p` then sets
    // the attributes of the file that it wrote, which fails if the file vanishes once it is
    // closed. So the written file lingers as a ghost file.
    cp("-p", &release_dir.join(filename), &playlist_dir.join(filename));
    // The attributes of the ghost file are served.
    assert!(playlist_dir.join(filename).is_file());
    let track = playlist_dir.join("1. BLACKPINK - Track 1.m4a");
    assert!(track.is_file());
    let playlist = || fs::read_to_string(playlists.join("New Jeans.toml")).unwrap();
    assert!(playlist().contains("BLACKPINK - Track 1"));
    // Delete track from playlist.
    fs::remove_file(&track).unwrap();
    assert!(!track.exists());
    assert!(!playlist().contains("BLACKPINK - Track 1"));
    // Delete playlist.
    fs::remove_dir(&playlist_dir).unwrap();
    assert!(!playlists.join("New Jeans.toml").exists());
}

fn nfd(name: &str) -> String {
    name.nfd().collect()
}

/// A library with names outside of ASCII: a release, its artist and label, and a collage and a
/// playlist whose files have decomposed names, as programs on macOS often create them.
fn unicode_library() -> TestLibrary {
    let library = TestLibrary::new();
    let c = &library.config;
    let source_dir = library.source_dir();
    for filename in ["01.m4a", "02.m4a"] {
        let mut tags = AudioTags::from_file(&source_dir.join("Test Release 1").join(filename)).unwrap();
        let artists = ArtistMapping {
            main: vec![Artist::new("Hallé")],
            ..ArtistMapping::default()
        };
        tags.releasetitle = Some("Ænima é".to_owned());
        tags.label = vec!["Édition".to_owned()];
        tags.releaseartists = artists.clone();
        tags.trackartists = artists;
        tags.flush(c.write_parent_genres, true).unwrap();
    }
    for (from, to) in [
        ("!collages/Rose Gold.toml", "!collages/Rosé.toml"),
        ("!playlists/Lala Lisa.toml", "!playlists/Café.toml"),
        ("!playlists/Lala Lisa.jpg", "!playlists/Café.jpg"),
    ] {
        fs::rename(source_dir.join(from), source_dir.join(nfd(to))).unwrap();
    }
    update_cache(c, false, false).unwrap();
    library
}

/// A program that decomposes names, like Finder does, can use every path that we list in NFC.
#[test]
fn test_nfd_paths() {
    let library = unicode_library();
    let root = library.mount_dir();
    let release = "Hallé - 1990. Ænima é [NEW]";
    let Some(_mount) = mount(&library) else { return };
    for parent in ["1. Releases", "2. Artists/Hallé", "5. Labels/Édition"] {
        assert!(ls(&root, &nfd(parent)).contains(release), "{parent}");
        let track = root.join(nfd(&format!("{parent}/{release}/01. Track 1.m4a")));
        assert!(fs::read(&track).unwrap().iter().any(|byte| *byte != 0), "{parent}");
    }
    assert_eq!(entry_names(&root.join("7. Collages")), ["Rosé"]);
    assert_eq!(entry_names(&root.join("8. Playlists")), ["Café"]);
    assert!(root.join(nfd("7. Collages/Rosé")).is_dir());
    assert!(root.join(nfd("8. Playlists/Café/cover.jpg")).is_file());

    // Create, fill, rename, and delete with NFD names.
    fs::create_dir(root.join(nfd("7. Collages/Olé"))).unwrap();
    assert!(library.source_dir().join("!collages/Olé.toml").is_file());
    cp(
        "-r",
        &root.join(nfd(&format!("1. Releases/{release}"))),
        &root.join(nfd(&format!("7. Collages/Olé/{release}"))),
    );
    assert!(root.join(format!("7. Collages/Olé/1. {release}")).is_dir());
    fs::rename(root.join(nfd("7. Collages/Olé")), root.join(nfd("7. Collages/Voilà"))).unwrap();
    assert_eq!(ls(&root, "7. Collages"), set(&["Rosé", "Voilà"]));
    fs::remove_dir(root.join(nfd("7. Collages/Voilà"))).unwrap();
    fs::remove_dir(root.join(nfd("7. Collages/Rosé"))).unwrap();
    assert_eq!(entry_names(&root.join("7. Collages")), Vec::<String>::new());

    // Rename a playlist whose files on disk have NFD names.
    fs::rename(root.join(nfd("8. Playlists/Café")), root.join(nfd("8. Playlists/Thé"))).unwrap();
    assert_eq!(ls(&library.source_dir(), "!playlists"), set(&["Thé.toml", "Thé.jpg"]));
}

/// The inode of the root of the virtual filesystem.
const ROOT_INODE: u64 = 1;

/// The inode of a path, found by looking up each name of it.
fn walk(vfs: &mut VirtualFS, path: &str) -> Result<u64, FsError> {
    path.split('/')
        .try_fold(ROOT_INODE, |inode, name| Ok(vfs.lookup(inode, name.as_bytes())?.ino))
}

/// The entries of an open directory, without `.` and `..`, and their inodes.
fn read_entries(vfs: &mut VirtualFS, fh: u64) -> Vec<(String, u64)> {
    let mut entries: Vec<(String, u64)> = vfs
        .readdir(fh, 0)
        .into_iter()
        .filter(|(name, _, _)| name != "." && name != "..")
        .map(|(name, attributes, _)| (name, attributes.ino))
        .collect();
    entries.sort();
    entries
}

/// The names of the entries of a directory.
fn list(vfs: &mut VirtualFS, inode: u64) -> Vec<String> {
    let fh = vfs.opendir(inode).unwrap();
    let entries = read_entries(vfs, fh);
    vfs.releasedir(fh);
    entries.into_iter().map(|(name, _)| name).collect()
}

/// NFD names against the FUSE operations without a mount: the CI of macOS cannot mount a FUSE
/// filesystem, and the host filesystem there treats names differently than on Linux.
#[test]
fn test_nfd_operations() {
    let library = unicode_library();
    let c = &library.config;
    let mut vfs = VirtualFS::new(Arc::new(c.clone()));
    let vfs = &mut vfs;
    let release = "Hallé - 1990. Ænima é [NEW]";
    for parent in ["1. Releases", "2. Artists/Hallé", "5. Labels/Édition"] {
        // Look up before listing, so that the lookup is not served from the cache of the listing.
        let inode = walk(vfs, &nfd(&format!("{parent}/{release}"))).unwrap();
        let parent_inode = walk(vfs, &nfd(parent)).unwrap();
        let fh = vfs.opendir(parent_inode).unwrap();
        assert!(read_entries(vfs, fh).contains(&(release.to_owned(), inode)), "{parent}");
        vfs.releasedir(fh);
        let track = walk(vfs, &nfd(&format!("{parent}/{release}/01. Track 1.m4a"))).unwrap();
        let fh = vfs.open(track, libc::O_RDONLY).unwrap();
        assert!(vfs.read(fh, 0, 256).unwrap().iter().any(|byte| *byte != 0), "{parent}");
        vfs.release(fh).unwrap();
    }
    let collages = walk(vfs, "7. Collages").unwrap();
    let playlists = walk(vfs, "8. Playlists").unwrap();
    vfs.mkdir(collages, nfd("Olé").as_bytes()).unwrap();
    vfs.rename(collages, nfd("Olé").as_bytes(), collages, nfd("Voilà").as_bytes())
        .unwrap();
    vfs.rename(playlists, nfd("Café").as_bytes(), playlists, nfd("Thé").as_bytes())
        .unwrap();
    assert_eq!(list(vfs, collages), ["Rosé", "Voilà"]);
    assert_eq!(list_collages(c).unwrap(), ["Rosé", "Voilà"]);
    assert_eq!(list(vfs, playlists), ["Thé"]);
    assert_eq!(list_playlists(c).unwrap(), ["Thé"]);
    let playlist = walk(vfs, &nfd("8. Playlists/Thé")).unwrap();
    assert!(list(vfs, playlist).contains(&"cover.jpg".to_owned()));
    vfs.rmdir(collages, nfd("Rosé").as_bytes()).unwrap();
    vfs.rmdir(collages, nfd("Voilà").as_bytes()).unwrap();
    assert_eq!(list(vfs, collages), Vec::<String>::new());
}

/// The cover art of a directory of a mount: the listed files named `cover`, and the content of the
/// first of them. A name that was just written resolves for a grace period, so the names are read
/// from the listing.
fn covers(dir: &Path) -> (Vec<String>, Vec<u8>) {
    let names: Vec<String> = entry_names(dir)
        .into_iter()
        .filter(|name| Path::new(name).file_stem().is_some_and(|stem| stem == "cover"))
        .collect();
    let Some(name) = names.first() else {
        return (names, vec![]);
    };
    // macFUSE reads a file up to the size that it last knew of, and learns the size of a file that
    // changed underneath it when the file is looked up, but not when the file is opened.
    let _ = fs::metadata(dir.join(name));
    let content = fs::read(dir.join(name)).unwrap_or_default();
    (names, content)
}

#[test]
fn test_cover_art_actions() {
    let library = TestLibrary::new();
    let root = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    let cover_is = |dir: &Path, name: &str, content: &str| covers(dir) == (vec![name.to_owned()], content.into());

    // A release. A cover art written under any of the valid names becomes the cover art.
    let release_dir = root.join("1. Releases/BLACKPINK - 1990. I Love Blackpink [NEW]");
    assert!(!release_dir.join("cover.jpg").is_file());
    fs::write(release_dir.join("folder.jpg"), "hi").unwrap();
    wait_for_release(|| cover_is(&release_dir, "cover.jpg", "hi"));
    // A second write to the same name.
    fs::write(release_dir.join("cover.jpg"), "bye").unwrap();
    wait_for_release(|| cover_is(&release_dir, "cover.jpg", "bye"));
    // A third write with another extension replaces the cover art.
    fs::write(release_dir.join("front.png"), "hi").unwrap();
    wait_for_release(|| cover_is(&release_dir, "cover.png", "hi"));

    // A playlist, whose cover art can also be deleted.
    let playlist_dir = root.join("8. Playlists/Lala Lisa");
    assert!(playlist_dir.join("cover.jpg").is_file());
    fs::write(playlist_dir.join("folder.jpg"), "hi").unwrap();
    wait_for_release(|| cover_is(&playlist_dir, "cover.jpg", "hi"));
    fs::write(playlist_dir.join("cover.jpg"), "bye").unwrap();
    wait_for_release(|| cover_is(&playlist_dir, "cover.jpg", "bye"));
    fs::write(playlist_dir.join("front.png"), "hi").unwrap();
    wait_for_release(|| cover_is(&playlist_dir, "cover.png", "hi"));
    fs::remove_file(playlist_dir.join("cover.png")).unwrap();
    assert!(!playlist_dir.join("cover.png").exists());
}

#[test]
fn test_delete_release() {
    let library = TestLibrary::new();
    let root = library.mount_dir();
    let dirname = "NewJeans - 1990. I Love NewJeans";
    let Some(_mount) = mount(&library) else { return };
    // `rm -r` unlinks the files of a directory before it removes the directory, and fails if an
    // unlink fails. So the unlink of a file that we cannot delete does nothing. Test the tool that
    // a user deletes with.
    let status = Command::new("rm")
        .arg("-r")
        .arg(root.join("1. Releases").join(dirname))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!root.join("1. Releases").join(dirname).exists());
    assert!(!root.join("1. Releases").join(format!("{dirname} [NEW]")).is_dir());
    assert!(!library.source_dir().join("Test Release 3").exists());
}

/// An error from an out of date cache fails the operation, and not the virtual filesystem.
#[test]
fn test_read_from_deleted_file() {
    let library = TestLibrary::new();
    let root = library.mount_dir();
    fs::remove_file(library.source_dir().join("Test Release 1/01.m4a")).unwrap();
    let Some(_mount) = mount(&library) else { return };
    let track = root.join("1. Releases/BLACKPINK - 1990. I Love Blackpink [NEW]/01. Track 1.m4a");
    assert!(fs::File::open(track).is_err());
    // The virtual filesystem still serves. Had it crashed, the mount would be gone shortly after.
    std::thread::sleep(Duration::from_millis(50));
    assert!(root.join("1. Releases").is_dir());
}

#[test]
fn test_blacklist_and_whitelist() {
    let mut library = TestLibrary::seeded();
    let root = library.mount_dir();
    let listed = [
        "2. Artists/Bass Man",
        "3. Genres/Techno",
        "4. Descriptors/Warm",
        "5. Labels/Silk Music",
    ];
    let others = [
        "2. Artists/Techno Man",
        "3. Genres/Deep House",
        "4. Descriptors/Hot",
        "5. Labels/Native State",
    ];
    for (kind, shown, hidden) in [("blacklist", others, listed), ("whitelist", listed, others)] {
        library.configure(
            "",
            &format!(
                "artists_{kind} = [\"Bass Man\"]\ngenres_{kind} = [\"Techno\"]\n\
                 descriptors_{kind} = [\"Warm\"]\nlabels_{kind} = [\"Silk Music\"]\n"
            ),
        );
        let Some(_mount) = mount(&library) else { return };
        for dir in shown {
            assert!(root.join(dir).is_dir(), "{kind}: {dir}");
        }
        for dir in hidden {
            assert!(!root.join(dir).exists(), "{kind}: {dir}");
        }
    }
}

#[test]
fn test_pinned() {
    let mut library = TestLibrary::seeded();
    let root = library.mount_dir();
    let pinned = "artists_pinned = [\"Techno Man\"]\ngenres_pinned = [\"Techno\"]\n\
                  descriptors_pinned = [\"Warm\"]\nlabels_pinned = [\"Silk Music\"]\n";
    let first = |dir: &str| entry_names(&root.join(dir)).remove(0);
    library.configure("", pinned);
    {
        let Some(_mount) = mount(&library) else { return };
        // Pinned entries are prefixed with `!`, so they sort first. Unpinned entries are unchanged.
        assert_eq!(first("2. Artists"), "!Techno Man");
        assert_eq!(first("3. Genres"), "!Techno");
        assert_eq!(first("4. Descriptors"), "!Warm");
        assert_eq!(first("5. Labels"), "!Silk Music");
        assert!(root.join("2. Artists/Bass Man").is_dir());
        // The unprefixed names of the pinned entries no longer exist.
        for dir in [
            "2. Artists/Techno Man",
            "3. Genres/Techno",
            "4. Descriptors/Warm",
            "5. Labels/Silk Music",
        ] {
            assert!(!root.join(dir).exists(), "{dir}");
        }
        // The pinned directories contain the same releases and tracks as they would unpinned.
        for dir in [
            "2. Artists/!Techno Man",
            "3. Genres/!Techno",
            "4. Descriptors/!Warm",
            "5. Labels/!Silk Music",
        ] {
            assert!(root.join(dir).join(R1_VNAME).join("01. Track 1.m4a").is_file(), "{dir}");
            assert!(
                root.join(dir)
                    .join(ALL_TRACKS)
                    .join("Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a")
                    .is_file(),
                "{dir}"
            );
        }
    }
    // The prefix is configurable.
    library.configure("", &format!("{pinned}pinned_prefix = \"+ \"\n"));
    let Some(_mount) = mount(&library) else { return };
    assert_eq!(first("2. Artists"), "+ Techno Man");
    assert!(!root.join("2. Artists/!Techno Man").exists());
    assert!(
        root.join("3. Genres/+ Techno")
            .join(R1_VNAME)
            .join("01. Track 1.m4a")
            .is_file()
    );
}

#[test]
fn test_hide_new_release_classifiers() {
    let mut library = TestLibrary::seeded();
    library.configure(
        "",
        "hide_genres_with_only_new_releases = true\nhide_descriptors_with_only_new_releases = true\n\
         hide_labels_with_only_new_releases = true\n",
    );
    let Some(_mount) = mount(&library) else { return };
    assert_paths(
        &library.mount_dir(),
        &[
            "!3. Genres/Modern Classical",
            "!4. Descriptors/Wet",
            "!5. Labels/Native State",
            "3. Genres/Deep House/",
            "3. Genres/House/",
            "4. Descriptors/Warm/",
            "5. Labels/Silk Music/",
        ],
    );
}

/// Swapping the configuration against the FUSE operations without a mount, as the CI of macOS
/// cannot mount a FUSE filesystem. The reload signal and the command are tested end to end in the
/// tests of the command line.
#[test]
fn test_reload() {
    let mut library = TestLibrary::new();
    let mut vfs = VirtualFS::new(Arc::new(library.config.clone()));
    let vfs = &mut vfs;
    let release = "BLACKPINK - 1990. I Love Blackpink [NEW]";
    let artists_inode = walk(vfs, "2. Artists").unwrap();
    let release_inode = walk(vfs, &format!("1. Releases/{release}")).unwrap();
    let track_inode = walk(vfs, &format!("1. Releases/{release}/01. Track 1.m4a")).unwrap();
    assert_eq!(list(vfs, artists_inode), ["BLACKPINK", "Carly Rae Jepsen", "NewJeans"]);
    // Start reading a track and listing a directory under the first configuration.
    let track_fh = vfs.open(track_inode, libc::O_RDONLY).unwrap();
    let head = vfs.read(track_fh, 0, 256).unwrap();
    let dir_fh = vfs.opendir(release_inode).unwrap();
    let root_fh = vfs.opendir(ROOT_INODE).unwrap();
    // And start writing a cover art.
    let (cover_fh, _) = vfs
        .create(release_inode, b"cover.png", libc::O_CREAT | libc::O_WRONLY)
        .unwrap();
    vfs.write(cover_fh, 0, b"hello").unwrap();

    library.configure(
        "",
        "artists_blacklist = [\"BLACKPINK\"]\n\
         [[vfs.views]]\nname = \"Albums\"\nentity = \"release\"\n\
         path_templates.release = \"{{ releasetitle }}\"\n\
         [[vfs.views]]\nname = \"2. Artists\"\nentity = \"artist\"\n",
    );
    vfs.reload(Arc::new(library.config.clone()));

    // A listing that was opened before the reload completes with the entries it was opened with,
    // but those entries do not resolve anymore.
    let names: Vec<String> = read_entries(vfs, root_fh).into_iter().map(|(name, _)| name).collect();
    assert!(names.contains(&"1. Releases".to_owned()));
    vfs.releasedir(root_fh);
    assert_eq!(walk(vfs, "1. Releases"), Err(FsError::ENOENT));
    // The new views, names, and blacklist are served, to old and new inodes alike.
    assert_eq!(list(vfs, ROOT_INODE), ["2. Artists", "Albums"]);
    assert_eq!(list(vfs, artists_inode), ["Carly Rae Jepsen", "NewJeans"]);
    let albums = walk(vfs, "Albums").unwrap();
    assert!(list(vfs, albums).contains(&"I Love Blackpink".to_owned()));
    // The paths that the new configuration does not serve are gone.
    for inode in [track_inode, release_inode] {
        assert_eq!(vfs.getattr(inode).err(), Some(FsError::ENOENT));
    }
    assert!(walk(vfs, "2. Artists/BLACKPINK").is_err());
    // The handles opened before the reload keep working until they are released.
    assert_eq!(vfs.read(track_fh, 0, 256).unwrap(), head);
    vfs.release(track_fh).unwrap();
    let entries: Vec<String> = vfs.readdir(dir_fh, 0).into_iter().map(|(name, _, _)| name).collect();
    assert_eq!(entries[..2], [".", ".."]);
    vfs.releasedir(dir_fh);
    // Including the write that was in flight.
    vfs.release(cover_fh).unwrap();
    let album = walk(vfs, "Albums/I Love Blackpink").unwrap();
    assert!(list(vfs, album).contains(&"cover.png".to_owned()));
}
