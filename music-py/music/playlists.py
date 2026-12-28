"""
The playlists module provides functions for interacting with playlists.
"""

from music._rust import (
    PlaylistAlreadyExistsError as PlaylistAlreadyExistsError,
    PlaylistDoesNotExistError as PlaylistDoesNotExistError,
    PlaylistModifiedDuringEditError as PlaylistModifiedDuringEditError,
    add_track_to_playlist as add_track_to_playlist,
    create_playlist as create_playlist,
    delete_playlist as delete_playlist,
    delete_playlist_cover_art as delete_playlist_cover_art,
    playlist_path as playlist_path,
    remove_track_from_playlist as remove_track_from_playlist,
    rename_playlist as rename_playlist,
    serialize_playlist as serialize_playlist,
    set_playlist_cover_art as set_playlist_cover_art,
    upsert_playlist as upsert_playlist,
)
