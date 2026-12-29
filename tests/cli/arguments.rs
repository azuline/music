//! How the commands resolve their arguments and edit entities. The virtual filesystem is mounted
//! where a test resolves a path in it.

use std::fs;
use std::path::Path;

use music::audiotags::AudioTags;
use music::cache::{get_release, update_cache};
use music::testing::{TestLibrary, copy_dir};
use unicode_normalization::UnicodeNormalization;

use crate::common::{mount, music};

/// The name of the error that a command fails with.
fn error(library: &TestLibrary, args: &[&str]) -> String {
    music(library, args).exits(1).run().error().to_owned()
}

/// The value of a key of what a print command prints.
fn printed(library: &TestLibrary, entity: &str, arg: &Path, key: &str) -> String {
    let output = music(library, &[entity, "print", arg.to_str().unwrap()]).run().json();
    output[key].as_str().unwrap().to_owned()
}

/// The descriptions of the entries of a collage or playlist file.
fn descriptions(path: &Path, key: &str) -> Vec<String> {
    let data: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
    data[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["description_meta"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn test_parse_release_from_path() {
    let library = TestLibrary::seeded();
    let Some(_mount) = mount(&library) else { return };
    let releases = library.mount_dir().join("1. Releases");
    let release = releases.join("Techno Man & Bass Man - 2023. Release 1 [FAVORITE]");
    // A directory is resolved.
    assert_eq!(printed(&library, "releases", &release, "id"), "r1");
    // A UUID is taken as it is.
    assert_eq!(
        error(&library, &["releases", "print", "0190b1a5-2d8c-7b6e-9f3a-5c1d2e3f4a5b"]),
        "music.releases.ReleaseDoesNotExistError"
    );
    // A path that does not exist, a directory that is not a release, and a file are errors.
    for path in [releases.join("lalala"), releases, release.join("01. Track 1.m4a")] {
        assert_eq!(
            error(&library, &["releases", "print", path.to_str().unwrap()]),
            "music_cli.cli.InvalidReleaseArgError",
            "{path:?}"
        );
    }
}

/// The path of an ignored duplicate does not act on the release that kept the ID.
#[test]
fn test_parse_release_from_ignored_duplicate_path() {
    let library = TestLibrary::new();
    let c = &library.config;
    let source_dir = library.source_dir();
    let retained = source_dir.join("Test Release 1");
    let duplicate = source_dir.join("Test Release 1 copy");
    copy_dir(&retained, &duplicate);
    update_cache(c, false, false).unwrap();
    let release_id = printed(&library, "releases", &retained, "id");
    let release = get_release(c, &release_id).unwrap().unwrap();
    assert_eq!(release.source_path, retained);
    let duplicate_arg = duplicate.to_str().unwrap();
    assert_eq!(
        error(&library, &["releases", "print", duplicate_arg]),
        "music_cli.cli.DuplicateReleaseArgError"
    );
    // Deleting by the path of the duplicate fails and leaves both directories alone.
    assert_eq!(
        error(&library, &["releases", "delete", duplicate_arg]),
        "music_cli.cli.DuplicateReleaseArgError"
    );
    assert!(retained.is_dir());
    assert!(duplicate.is_dir());
    assert_eq!(get_release(c, &release_id).unwrap().as_ref(), Some(&release));

    // As does a symlink in the source directory to a duplicate that lives outside of it.
    let outside = library.dir().join("zoutside");
    copy_dir(&retained, &outside);
    let link = source_dir.join("Test Release 1 link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    update_cache(c, false, false).unwrap();
    assert_eq!(
        error(&library, &["releases", "print", link.to_str().unwrap()]),
        "music_cli.cli.DuplicateReleaseArgError"
    );
    assert_eq!(get_release(c, &release_id).unwrap().as_ref(), Some(&release));

    // The retained path and the release ID still work.
    assert_eq!(printed(&library, "releases", Path::new(&release_id), "id"), release_id);
    music(&library, &["releases", "delete", retained.to_str().unwrap()]).run();
    assert!(!retained.exists());
    assert!(duplicate.is_dir());
}

#[test]
fn test_parse_track_id_from_path() {
    let library = TestLibrary::new();
    let source_dir = library.source_dir();
    let track = source_dir.join("Test Release 1/01.m4a");
    let track_id = AudioTags::from_file(&track).unwrap().id.unwrap();
    let Some(_mount) = mount(&library) else { return };
    // The path of a track is resolved, and a UUID is taken as it is.
    assert_eq!(printed(&library, "tracks", &track, "id"), track_id);
    assert_eq!(printed(&library, "tracks", Path::new(&track_id), "id"), track_id);
    // A path that does not exist, a directory, and a directory with the name of a track are errors.
    fs::create_dir(source_dir.join("hi.m4a")).unwrap();
    for path in [
        library.mount_dir().join("1. Releases/lalala"),
        source_dir.join("Test Release 1"),
        source_dir.join("hi.m4a"),
    ] {
        assert_eq!(
            error(&library, &["tracks", "print", path.to_str().unwrap()]),
            "music_cli.cli.InvalidTrackArgError",
            "{path:?}"
        );
    }
}

#[test]
fn test_parse_collage_and_playlist_name_from_path() {
    let library = TestLibrary::new();
    let source_dir = library.source_dir();
    let mount_dir = library.mount_dir();
    let Some(_mount) = mount(&library) else { return };
    let cases = [
        (
            "collages",
            "Collage",
            "Rose Gold",
            "7. Collages",
            "!collages",
            "8. Playlists/Lala Lisa",
        ),
        (
            "playlists",
            "Playlist",
            "Lala Lisa",
            "8. Playlists",
            "!playlists",
            "7. Collages/Rose Gold",
        ),
    ];
    for (entity, kind, name, view, dir, other) in cases {
        // The path of the directory, the path of the file, and the name are resolved.
        for arg in [
            mount_dir.join(view).join(name),
            source_dir.join(dir).join(format!("{name}.toml")),
            Path::new(name).to_owned(),
        ] {
            assert_eq!(printed(&library, entity, &arg, "name"), name, "{arg:?}");
        }
        // Directories of other entities are not resolved to a name.
        for path in [mount_dir.join(other), source_dir.join("Test Release 1")] {
            let output = music(&library, &[entity, "print", path.to_str().unwrap()])
                .exits(1)
                .run();
            assert_eq!(
                output.stdout,
                format!(
                    "music.{entity}.{kind}DoesNotExistError: {kind} {} does not exist\n",
                    path.display()
                )
            );
        }
    }
}

/// Paths may have decomposed names, as on macOS, while the names of the views are composed.
#[test]
fn test_parse_argument_from_path_in_decomposed_view() {
    let mut library = TestLibrary::new();
    library.configure(
        "",
        "[[vfs.views]]\nname = \"Été\"\nentity = \"collage\"\n[[vfs.views]]\nname = \"Thé\"\nentity = \"playlist\"\n",
    );
    let Some(_mount) = mount(&library) else { return };
    let decomposed = |name: &str| library.mount_dir().join(name.nfd().collect::<String>());
    let collage = decomposed("Été").join("Rose Gold");
    assert_eq!(printed(&library, "collages", &collage, "name"), "Rose Gold");
    let playlist = decomposed("Thé").join("Lala Lisa");
    assert_eq!(printed(&library, "playlists", &playlist, "name"), "Lala Lisa");
}

#[test]
fn test_release_cover_command_names() {
    let library = TestLibrary::empty();
    let commands = music(&library, &["releases", "--help"]).run().stdout;
    assert!(commands.contains("set-cover "));
    assert!(commands.contains("delete-cover "));
    assert!(!commands.contains("set-cover-release"));
    assert!(!commands.contains("delete-cover-release"));
}

#[test]
fn test_commands_resolve_path_arguments() {
    let library = TestLibrary::new();
    for (entity, file) in [
        ("collages", "!collages/Rose Gold.toml"),
        ("playlists", "!playlists/Lala Lisa.toml"),
    ] {
        let path = library.source_dir().join(file);
        let name = path.file_stem().unwrap().to_str().unwrap();
        assert_eq!(printed(&library, entity, &path, "name"), name);
        music(&library, &[entity, "delete", path.to_str().unwrap()]).run();
        assert!(!path.exists());
    }
}

#[test]
fn test_edit_collage_and_playlist_print_and_apply() {
    let library = TestLibrary::new();
    let collage = library.source_dir().join("!collages/Rose Gold.toml");
    let lines: Vec<String> = music(&library, &["collages", "edit", "--print", "Rose Gold"])
        .run()
        .stdout
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), 2);
    let reversed = [lines[1].clone(), lines[0].clone()];
    // Apply from the standard input.
    music(&library, &["collages", "edit", "--apply", "-", "Rose Gold"])
        .stdin(&reversed.join("\n"))
        .run();
    assert_eq!(descriptions(&collage, "releases"), reversed);
    // Apply from a file.
    let editfile = library.dir().join("cache/edit.txt");
    fs::write(&editfile, format!("{}\n", lines[0])).unwrap();
    let editfile = editfile.to_str().unwrap();
    music(&library, &["collages", "edit", "--apply", editfile, "Rose Gold"]).run();
    assert_eq!(descriptions(&collage, "releases"), lines[..1]);
    assert_eq!(
        error(
            &library,
            &["collages", "edit", "--print", "--apply", editfile, "Rose Gold"]
        ),
        "music_cli.cli.InvalidEditOptionsError"
    );

    let playlist = library.source_dir().join("!playlists/Lala Lisa.toml");
    let lines: Vec<String> = music(&library, &["playlists", "edit", "--print", "Lala Lisa"])
        .run()
        .stdout
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), 2);
    let reversed = [lines[1].clone(), lines[0].clone()];
    music(&library, &["playlists", "edit", "--apply", "-", "Lala Lisa"])
        .stdin(&reversed.join("\n"))
        .run();
    assert_eq!(descriptions(&playlist, "tracks"), reversed);
}

#[test]
fn test_edit_release_print_and_apply() {
    let library = TestLibrary::new();
    let c = &library.config;
    let release_id = library.release_id("Test Release 1");
    let text = music(&library, &["releases", "edit", "--print", &release_id])
        .run()
        .stdout;
    assert_eq!(
        text.parse::<toml::Table>().unwrap()["title"].as_str(),
        Some("I Love Blackpink")
    );
    let edited = text.replace("title = \"I Love Blackpink\"", "title = \"I Really Love Blackpink\"");
    assert_ne!(edited, text);
    music(&library, &["releases", "edit", "--apply", "-", &release_id])
        .stdin(&edited)
        .run();
    let release = get_release(c, &release_id).unwrap().unwrap();
    assert_eq!(release.releasetitle, "I Really Love Blackpink");
    // The printed text is the text that was applied.
    assert_eq!(
        music(&library, &["releases", "edit", "--print", &release_id])
            .run()
            .stdout,
        edited
    );
    // An empty submission is rejected, rather than taken as no change.
    assert_eq!(
        error(&library, &["releases", "edit", "--apply", "-", &release_id]),
        "music.releases.ReleaseEditFailedError"
    );
}
