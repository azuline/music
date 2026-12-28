//! Python bindings for `music-core`, built as the `music._rust` extension module.
//!
//! Each module binds the `music-core` module of the same name. The Python package `music` decides
//! which of these bindings replace its own implementations; see `ported` in `music/common.py`. The
//! types of everything exported here are declared in `music/_rust.pyi`.

use pyo3::prelude::*;

mod audiotags;
mod cache;
mod collages;
mod common;
mod config;
mod genre_hierarchy;
mod logging;
mod playlists;
mod releases;
mod rule_parser;
mod rules;
mod templates;
mod tracks;
mod virtualfs;
mod watcher;

#[pymodule]
mod _rust {
    use super::*;

    #[pymodule_export]
    use crate::audiotags::{
        MusicDate, MusicDateRange, UnsupportedFiletypeError, UnsupportedTagValueTypeError, audio_tags_flush,
        audio_tags_from_file, format_artist_string, parse_artist_string, read_audio_file_state, read_embedded_arts,
        remove_embedded_arts,
    };
    #[pymodule_export]
    use crate::cache::{
        Lock, artist_exists, collage_lock_name, descriptor_exists, filter_releases, filter_tracks,
        find_release_datafile, genre_exists, get_collage, get_collage_releases, get_playlist, get_playlist_tracks,
        get_release, get_release_logtext, get_track, get_track_logtext, get_tracks_of_release, get_tracks_of_releases,
        label_exists, list_artists, list_case_variants, list_collages, list_descriptors, list_genres, list_labels,
        list_playlists, list_reflushable_track_ids, list_release_ids_in_collages, list_releases,
        list_releases_of_tracks, list_track_ids_in_playlists, list_tracks, lock, make_release_logtext,
        make_track_logtext, maybe_invalidate_cache_database, playlist_lock_name, release_lock_name,
        release_within_collage, track_within_playlist, track_within_release, update_cache,
        update_cache_evict_nonexistent_collages, update_cache_evict_nonexistent_playlists,
        update_cache_evict_nonexistent_releases, update_cache_for_collages, update_cache_for_playlists,
        update_cache_for_releases,
    };
    #[pymodule_export]
    use crate::collages::{
        CollageAlreadyExistsError, CollageDoesNotExistError, CollageModifiedDuringEditError, DescriptionMismatchError,
        add_release_to_collage, collage_path, create_collage, delete_collage, remove_release_from_collage,
        rename_collage, serialize_collage, upsert_collage,
    };
    #[pymodule_export]
    use crate::common::{
        ArtistDoesNotExistError, DescriptorDoesNotExistError, GenreDoesNotExistError, LabelDoesNotExistError,
        MusicError, MusicExpectedError, normalize_unicode, sanitize_dirname, sanitize_filename,
    };
    #[pymodule_export]
    use crate::config::{ConfigDecodeError, ConfigNotFoundError, MissingConfigKeyError, config_parse};
    #[pymodule_export]
    use crate::playlists::{
        PlaylistAlreadyExistsError, PlaylistDoesNotExistError, PlaylistModifiedDuringEditError, add_track_to_playlist,
        create_playlist, delete_playlist, delete_playlist_cover_art, playlist_path, remove_track_from_playlist,
        rename_playlist, serialize_playlist, set_playlist_cover_art, upsert_playlist,
    };
    #[pymodule_export]
    use crate::releases::{
        InvalidCoverArtFileError, InvalidRatingValueError, InvalidReleaseEditResumeFileError, ReleaseDoesNotExistError,
        ReleaseEditFailedError, UnknownArtistRoleError, create_single_release, delete_release,
        delete_release_cover_art, find_releases_matching_rule, find_releases_with_matching_track,
        list_tag_entities_of_releases, reflush_releases, run_actions_on_release, serialize_release_metadata,
        set_release_cover_art, set_release_rating, toggle_release_favorite, toggle_release_new,
        upsert_release_metadata,
    };
    #[pymodule_export]
    use crate::rule_parser::{
        InvalidRuleError, action_parse, action_str, list_matchers, matcher_expression_str, matcher_parse, pattern_str,
        rule_parse, rule_str,
    };
    #[pymodule_export]
    use crate::rules::{
        InvalidReplacementValueError, MissingConfirmerError, TrackTagNotAllowedError, execute_metadata_rule,
        execute_stored_metadata_rules, matches_pattern,
    };
    #[pymodule_export]
    use crate::templates::{
        InvalidPathTemplateError, PathTemplate, evaluate_release_template, evaluate_track_template, get_sample_music,
        path_template_config_parse, path_template_triad_parse,
    };
    #[pymodule_export]
    use crate::tracks::{
        TrackDoesNotExistError, expand_case_insensitive_matcher, find_tracks_matching_rule, run_actions_on_track,
    };

    #[pymodule_export]
    use crate::virtualfs::{
        EntryAttributes, FUSEError, VirtualFS, mount_virtualfs, reload_virtualfs, unmount_virtualfs,
        validate_virtualfs_config,
    };
    #[pymodule_export]
    use crate::watcher::start_watchdog;

    #[pymodule_init]
    fn init(m: &Bound<'_, PyModule>) -> PyResult<()> {
        let py = m.py();
        logging::init();
        audiotags::init(py)?;
        collages::init(py)?;
        common::init(py)?;
        config::init(py)?;
        playlists::init(py)?;
        releases::init(py)?;
        rule_parser::init(py)?;
        rules::init(py)?;
        templates::init(py)?;
        tracks::init(py)?;
        virtualfs::init(py)?;
        m.add("InvalidConfigValueError", config::invalid_config_value_error(py)?)?;
        genre_hierarchy::init(m)?;
        m.add("VERSION", music_core::common::VERSION)
    }
}
