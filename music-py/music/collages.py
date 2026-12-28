"""
The collages module provides functions for interacting with collages.
"""

from music._rust import (
    CollageAlreadyExistsError as CollageAlreadyExistsError,
    CollageDoesNotExistError as CollageDoesNotExistError,
    CollageModifiedDuringEditError as CollageModifiedDuringEditError,
    DescriptionMismatchError as DescriptionMismatchError,
    add_release_to_collage as add_release_to_collage,
    collage_path as collage_path,
    create_collage as create_collage,
    delete_collage as delete_collage,
    remove_release_from_collage as remove_release_from_collage,
    rename_collage as rename_collage,
    serialize_collage as serialize_collage,
    upsert_collage as upsert_collage,
)
