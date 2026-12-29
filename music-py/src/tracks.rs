//! Bindings for `music_core::tracks`.

use music_core::rule_parser::MatcherExpression;
use music_core::tracks::{self, TracksError};
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::cache::{config_from_py, tracks_to_py};
use crate::common::{MusicExpectedError, set_python_module};
use crate::rule_parser::{actions_from_py, matcher_expression_from_py, matcher_expression_to_py};
use crate::rules::{Execution, rules_error};

create_exception!(_rust, TrackDoesNotExistError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    set_python_module(&py.get_type::<TrackDoesNotExistError>(), "music.tracks")
}

fn tracks_error(py: Python<'_>, e: TracksError) -> PyErr {
    match e {
        TracksError::TrackDoesNotExist(message) => TrackDoesNotExistError::new_err(message),
        TracksError::Rules(e) => rules_error(py, e),
    }
}

/// Expand a case-insensitive matcher into one case-sensitive matcher per case variant of its value
/// in the read cache, so that it can be looked up with the same exact filters as a case-sensitive
/// matcher. A matcher that is not case-insensitive is returned as is.
#[pyfunction]
pub fn expand_case_insensitive_matcher<'py>(
    c: &Bound<'py, PyAny>,
    matcher: &Bound<'py, PyAny>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let py = c.py();
    let config = config_from_py(c)?;
    let MatcherExpression::Matcher(matcher) = matcher_expression_from_py(matcher)? else {
        return Err(PyValueError::new_err("Only a single matcher can be expanded"));
    };
    let matchers = py
        .detach(|| tracks::expand_case_insensitive_matcher(&config, &matcher))
        .map_err(|e| rules_error(py, e))?;
    let module = py.import("music.rule_parser")?;
    matchers
        .into_iter()
        .map(|x| matcher_expression_to_py(&module, &MatcherExpression::Matcher(x)))
        .collect()
}

#[pyfunction]
#[pyo3(signature = (c, matcher, *, track_ids=None))]
pub fn find_tracks_matching_rule<'py>(
    c: &Bound<'py, PyAny>,
    matcher: &Bound<'py, PyAny>,
    track_ids: Option<Vec<String>>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let py = c.py();
    let config = config_from_py(c)?;
    let matcher = matcher_expression_from_py(matcher)?;
    let tracks = py
        .detach(|| tracks::find_tracks_matching_rule(&config, &matcher, track_ids.as_deref()))
        .map_err(|e| rules_error(py, e))?;
    tracks_to_py(py, &tracks)
}

/// Run rule engine actions on a track.
#[pyfunction]
#[pyo3(signature = (c, track_id, actions, *, dry_run=false, confirm_yes=false, preview=None, confirm=None))]
pub fn run_actions_on_track<'py>(
    c: &Bound<'py, PyAny>,
    track_id: &str,
    actions: &Bound<'py, PyAny>,
    dry_run: bool,
    confirm_yes: bool,
    preview: Option<Bound<'py, PyAny>>,
    confirm: Option<Bound<'py, PyAny>>,
) -> PyResult<()> {
    let config = config_from_py(c)?;
    let actions = actions_from_py(actions)?;
    Execution::new(c, dry_run, confirm_yes, preview, confirm)
        .run(&config, |c, options| {
            tracks::run_actions_on_track(c, track_id, &actions, options)
        })
        .map_err(|e| tracks_error(c.py(), e))
}
