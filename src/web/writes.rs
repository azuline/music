//! The writes that the browser makes to the library.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::Server;
use super::covers::{upload_extension, with_upload};
use crate::cache::{WriteLock, get_collage, get_playlist, get_release, try_write_lock};
use crate::collages::{
    add_release_to_collage, create_collage, delete_collage, remove_release_from_collage, rename_collage,
};
use crate::config::Config;
use crate::playlists::{
    add_track_to_playlist, create_playlist, delete_playlist, delete_playlist_cover_art, remove_track_from_playlist,
    rename_playlist, set_playlist_cover_art,
};
use crate::releases::{
    delete_release, delete_release_cover_art, set_release_cover_art, set_release_favorite, set_release_new,
    set_release_rating,
};

/// How long a write waits for the write lock before the server answers that the library is busy.
const WRITE_LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// A write to the library. Each sets something to a value instead of changing it relative to what
/// it is, so that a write which is sent twice has the effect of one.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Mutation {
    SetReleaseNew {
        id: String,
        value: bool,
    },
    SetReleaseFavorite {
        id: String,
        value: bool,
    },
    SetReleaseRating {
        id: String,
        value: Option<i64>,
    },
    DeleteRelease {
        id: String,
    },
    DeleteReleaseCover {
        id: String,
    },
    CreateCollage {
        name: String,
    },
    RenameCollage {
        name: String,
        new_name: String,
    },
    DeleteCollage {
        name: String,
    },
    AddReleaseToCollage {
        name: String,
        release: String,
    },
    RemoveReleaseFromCollage {
        name: String,
        release: String,
    },
    CreatePlaylist {
        name: String,
    },
    RenamePlaylist {
        name: String,
        new_name: String,
    },
    DeletePlaylist {
        name: String,
    },
    AddTrackToPlaylist {
        name: String,
        track: String,
    },
    RemoveTrackFromPlaylist {
        name: String,
        track: String,
    },
    DeletePlaylistCover {
        name: String,
    },
    /// Set an option of `[web.ui]`: `key` is its path below that table. Null unsets the option.
    SetUi {
        key: String,
        value: Value,
    },
}

/// An image that the browser uploads as a cover art.
pub struct CoverUpload<'a> {
    pub content_type: Option<&'a str>,
    pub image: &'a [u8],
}

#[derive(Debug)]
pub enum WriteError {
    /// Another write holds the write lock. The browser sends the write again.
    Busy,
    /// The write cannot be made. The browser drops it and shows the reason.
    Refused(String),
}

/// An error of the library is the reason that a write cannot be made.
impl<E: std::error::Error> From<E> for WriteError {
    fn from(e: E) -> Self {
        WriteError::Refused(e.to_string())
    }
}

type Result<T> = std::result::Result<T, WriteError>;

fn lock(c: &Config) -> Result<WriteLock> {
    try_write_lock(c, WRITE_LOCK_TIMEOUT)?.ok_or(WriteError::Busy)
}

/// Make a write.
///
/// The browser sends a write again when it does not hear back, so a write whose effect is already
/// there succeeds: creating what exists, deleting what is gone, renaming what was renamed.
pub fn apply_mutation(server: &Server, mutation: Mutation) -> Result<()> {
    validate_names(&mutation)?;
    let c = &server.config();
    let _lock = lock(c)?;
    let collage_exists = |name: &str| get_collage(c, name).map(|collage| collage.is_some());
    let playlist_exists = |name: &str| get_playlist(c, name).map(|playlist| playlist.is_some());
    match mutation {
        Mutation::SetReleaseNew { id, value } => set_release_new(c, &id, value)?,
        Mutation::SetReleaseFavorite { id, value } => set_release_favorite(c, &id, value)?,
        Mutation::SetReleaseRating { id, value } => set_release_rating(c, &id, value)?,
        Mutation::DeleteRelease { id } => {
            if get_release(c, &id)?.is_some() {
                delete_release(c, &id)?;
            }
        }
        Mutation::DeleteReleaseCover { id } => delete_release_cover_art(c, &id)?,
        Mutation::CreateCollage { name } => {
            if !collage_exists(&name)? {
                create_collage(c, &name)?;
            }
        }
        Mutation::RenameCollage { name, new_name } => {
            let renamed = !collage_exists(&name)? && collage_exists(&new_name)?;
            if !renamed {
                rename_collage(c, &name, &new_name)?;
            }
        }
        Mutation::DeleteCollage { name } => {
            if collage_exists(&name)? {
                delete_collage(c, &name)?;
            }
        }
        Mutation::AddReleaseToCollage { name, release } => add_release_to_collage(c, &name, &release)?,
        Mutation::RemoveReleaseFromCollage { name, release } => remove_release_from_collage(c, &name, &release)?,
        Mutation::CreatePlaylist { name } => {
            if !playlist_exists(&name)? {
                create_playlist(c, &name)?;
            }
        }
        Mutation::RenamePlaylist { name, new_name } => {
            let renamed = !playlist_exists(&name)? && playlist_exists(&new_name)?;
            if !renamed {
                rename_playlist(c, &name, &new_name)?;
            }
        }
        Mutation::DeletePlaylist { name } => {
            if playlist_exists(&name)? {
                delete_playlist(c, &name)?;
            }
        }
        Mutation::AddTrackToPlaylist { name, track } => add_track_to_playlist(c, &name, &track)?,
        Mutation::RemoveTrackFromPlaylist { name, track } => remove_track_from_playlist(c, &name, &track)?,
        Mutation::DeletePlaylistCover { name } => delete_playlist_cover_art(c, &name)?,
        Mutation::SetUi { key, value } => server.set_ui_setting(&key, &value)?,
    }
    Ok(())
}

pub fn set_release_cover(c: &Config, id: &str, upload: &CoverUpload) -> Result<()> {
    let extension = check_upload(upload)?;
    let _lock = lock(c)?;
    with_upload(c, extension, upload.image, |path| set_release_cover_art(c, id, path))??;
    Ok(())
}

pub fn set_playlist_cover(c: &Config, name: &str, upload: &CoverUpload) -> Result<()> {
    validate_name(name)?;
    let extension = check_upload(upload)?;
    let _lock = lock(c)?;
    with_upload(c, extension, upload.image, |path| set_playlist_cover_art(c, name, path))??;
    Ok(())
}

/// The extension of the file for an upload.
fn check_upload(upload: &CoverUpload) -> Result<&'static str> {
    upload.content_type.and_then(upload_extension).ok_or_else(|| {
        WriteError::Refused(format!(
            "A cover art must be a JPEG or a PNG image: got {}",
            upload.content_type.unwrap_or("no content type")
        ))
    })
}

/// Check the names of the collages and playlists in a mutation. They are written out here for every
/// mutation, so that a new one cannot be added without deciding what it names.
fn validate_names(mutation: &Mutation) -> Result<()> {
    match mutation {
        Mutation::CreateCollage { name }
        | Mutation::DeleteCollage { name }
        | Mutation::AddReleaseToCollage { name, release: _ }
        | Mutation::RemoveReleaseFromCollage { name, release: _ }
        | Mutation::CreatePlaylist { name }
        | Mutation::DeletePlaylist { name }
        | Mutation::AddTrackToPlaylist { name, track: _ }
        | Mutation::RemoveTrackFromPlaylist { name, track: _ }
        | Mutation::DeletePlaylistCover { name } => validate_name(name),
        Mutation::RenameCollage { name, new_name } | Mutation::RenamePlaylist { name, new_name } => {
            validate_name(new_name)?;
            validate_name(name)
        }
        Mutation::SetReleaseNew { .. }
        | Mutation::SetReleaseFavorite { .. }
        | Mutation::SetReleaseRating { .. }
        | Mutation::DeleteRelease { .. }
        | Mutation::DeleteReleaseCover { .. }
        | Mutation::SetUi { .. } => Ok(()),
    }
}

/// Collages and playlists are files, and their names are the names of the files.
fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.contains(['/', '\0']) {
        return Err(WriteError::Refused(format!("{name:?} is not a valid name")));
    }
    Ok(())
}
