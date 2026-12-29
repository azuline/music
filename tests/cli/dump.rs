use std::fs;

use music::audiotags::{AudioTags, MusicDate, MusicDateOrRange, MusicDateRange};
use music::cache::update_cache;
use music::common::{Artist, ArtistMapping};
use music::testing::{TestLibrary, copy_dir, testdata};
use unicode_normalization::UnicodeNormalization;

use crate::common::{assert_snapshot, music};

/// What the print commands print for the seeded cache.
#[test]
fn test_dump() {
    let library = TestLibrary::seeded_static();
    let commands: [(&str, &[&str]); 16] = [
        ("releases", &["releases", "print-all"]),
        ("releases_matcher", &["releases", "print-all", "releasetitle:2$"]),
        ("tracks", &["tracks", "print-all"]),
        ("tracks_matcher", &["tracks", "print-all", "'artist:Techno Man'"]),
        ("artist", &["artists", "print", "Bass Man"]),
        ("artists", &["artists", "print-all"]),
        ("genre", &["genres", "print", "Deep House"]),
        ("genres", &["genres", "print-all"]),
        ("label", &["labels", "print", "Silk Music"]),
        ("labels", &["labels", "print-all"]),
        ("descriptor", &["descriptors", "print", "Warm"]),
        ("descriptors", &["descriptors", "print-all"]),
        ("collage", &["collages", "print", "Rose Gold"]),
        ("collages", &["collages", "print-all"]),
        ("playlist", &["playlists", "print", "Lala Lisa"]),
        ("playlists", &["playlists", "print-all"]),
    ];
    for (name, args) in commands {
        let output = music(&library, args).run();
        // The output is JSON.
        output.json();
        assert_snapshot(&format!("dump_{name}.json"), &output.stdout);
    }
}

/// A name in NFD finds the entity, whose name is cached in NFC.
#[test]
fn test_dump_by_name_normalizes_unicode() {
    let library = TestLibrary::empty();
    let c = &library.config;
    let nfc: String = "Hallé".nfc().collect();
    let nfd: String = "Hallé".nfd().collect();
    assert_ne!(nfc, nfd);
    let release_dir = library.source_dir().join("r");
    copy_dir(&testdata().join("Test Release 1"), &release_dir);
    for filename in ["01.m4a", "02.m4a"] {
        let mut tags = AudioTags::from_file(&release_dir.join(filename)).unwrap();
        tags.releaseartists = ArtistMapping {
            main: vec![Artist::new(nfd.clone())],
            ..ArtistMapping::default()
        };
        tags.genre = vec![nfd.clone()];
        tags.label = vec![nfd.clone()];
        tags.descriptor = vec![nfd.clone()];
        tags.flush(c.write_parent_genres, true).unwrap();
    }
    update_cache(c, false, false).unwrap();

    let artist = music(&library, &["artists", "print", &nfd]).run().json();
    assert_eq!(artist["name"], nfc.as_str());
    assert_eq!(artist["roles"]["main"].as_array().unwrap().len(), 1);
    for kind in ["genres", "labels", "descriptors"] {
        let entity = music(&library, &[kind, "print", &nfd]).run().json();
        assert_eq!(entity["name"], nfc.as_str(), "{kind}");
        assert_eq!(entity["releases"].as_array().unwrap().len(), 1, "{kind}");
    }
}

/// The composition and recording dates of a release, which can be ranges, are printed and matched
/// in their string format.
#[test]
fn test_dump_composition_and_recording_dates() {
    type Field = fn(&mut AudioTags) -> &mut Option<MusicDateOrRange>;
    let cases: [(&str, i32, i32, Field); 2] = [
        ("compositiondate", 1804, 1808, |tags| &mut tags.compositiondate),
        ("recordingdate", 1955, 1959, |tags| &mut tags.recordingdate),
    ];
    for (key, start, end, field) in cases {
        let library = TestLibrary::new();
        let c = &library.config;
        let release_dir = library.source_dir().join("Test Release 1");
        let release_id = library.release_id("Test Release 1");
        let printed = music(&library, &["releases", "print", &release_id]).run().json();
        assert!(printed[key].is_null(), "{key}");

        for filename in ["01.m4a", "02.m4a"] {
            let mut tags = AudioTags::from_file(&release_dir.join(filename)).unwrap();
            *field(&mut tags) = Some(MusicDateOrRange::Range(MusicDateRange {
                start: MusicDate::new(start, None, None),
                end: MusicDate::new(end, None, None),
            }));
            tags.flush(c.write_parent_genres, true).unwrap();
        }
        update_cache(c, false, false).unwrap();
        let range = format!("{start}-{end}");
        let printed = music(&library, &["releases", "print", &release_id]).run().json();
        assert_eq!(printed[key], range.as_str());
        let tracks = music(&library, &["tracks", "print-all", &format!("{key}:^{range}$")])
            .run()
            .json();
        let tracks: Vec<(&str, &str)> = tracks
            .as_array()
            .unwrap()
            .iter()
            .map(|track| (track["release_id"].as_str().unwrap(), track[key].as_str().unwrap()))
            .collect();
        assert_eq!(tracks, [(release_id.as_str(), range.as_str()); 2]);
    }
    // The files of the release are still there: the dates were written to the tags in place.
    assert!(fs::exists(testdata().join("Test Release 1/01.m4a")).unwrap());
}
