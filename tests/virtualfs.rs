//! Tests of the virtual filesystem, which mount it with `music fs mount` and use it through plain
//! filesystem calls, as a user would.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use music::audiotags::AudioTags;
use music::cache::connect;
use music::collages::add_release_to_collage;
use music::testing::{TestLibrary, retry_for};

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
