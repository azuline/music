"""
The releases module encapsulates all mutations that can occur on release and track entities.
"""

from music._rust import (
    TrackDoesNotExistError as TrackDoesNotExistError,
    expand_case_insensitive_matcher as expand_case_insensitive_matcher,
    find_tracks_matching_rule as find_tracks_matching_rule,
    run_actions_on_track as run_actions_on_track,
)
