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
    use crate::collages::{
        CollageAlreadyExistsError, CollageDoesNotExistError, CollageModifiedDuringEditError, DescriptionMismatchError,
    };
    #[pymodule_export]
    use crate::common::{
        ArtistDoesNotExistError, DescriptorDoesNotExistError, GenreDoesNotExistError, LabelDoesNotExistError,
        MusicError, MusicExpectedError, normalize_unicode,
    };
    #[pymodule_export]
    use crate::config::{ConfigDecodeError, ConfigNotFoundError, MissingConfigKeyError, config_parse};
    #[pymodule_export]
    use crate::playlists::{PlaylistAlreadyExistsError, PlaylistDoesNotExistError, PlaylistModifiedDuringEditError};
    #[pymodule_export]
    use crate::releases::{
        InvalidCoverArtFileError, InvalidRatingValueError, InvalidReleaseEditResumeFileError, ReleaseDoesNotExistError,
        ReleaseEditFailedError, UnknownArtistRoleError,
    };
    #[pymodule_export]
    use crate::rule_parser::InvalidRuleError;
    #[pymodule_export]
    use crate::rules::{InvalidReplacementValueError, MissingConfirmerError, TrackTagNotAllowedError};
    #[pymodule_export]
    use crate::templates::{
        InvalidPathTemplateError, PathTemplate, evaluate_release_template, evaluate_track_template, get_sample_music,
        path_template_config_parse, path_template_triad_parse,
    };
    #[pymodule_export]
    use crate::tracks::TrackDoesNotExistError;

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
        m.add("InvalidConfigValueError", config::invalid_config_value_error(py)?)?;
        genre_hierarchy::init(m)?;
        m.add("VERSION", music_core::common::VERSION)
    }
}
