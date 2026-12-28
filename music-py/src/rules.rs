//! Bindings for `music_core::rules`.

use music_core::audiotags::MusicDateOrRange;
use music_core::config::Config;
use music_core::rules::{
    self, CallbackError, Change, ChangesConfirmer, ChangesPreviewer, ExecuteOptions, MetadataMutationPlan, RulesError,
    TagValue,
};
use pyo3::create_exception;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict};

use crate::audiotags::{audio_tags_to_py, optional_date_or_range_to_py};
use crate::cache::{cache_error, config_with_rules_from_py};
use crate::common::{MusicError, MusicExpectedError, set_python_module};
use crate::rule_parser::{pattern_from_py, rule_from_py};

create_exception!(_rust, TrackTagNotAllowedError, MusicExpectedError);
create_exception!(_rust, MissingConfirmerError, MusicError);
create_exception!(_rust, InvalidReplacementValueError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<TrackTagNotAllowedError>(),
        py.get_type::<MissingConfirmerError>(),
        py.get_type::<InvalidReplacementValueError>(),
    ] {
        set_python_module(&class, "music.rules")?;
    }
    Ok(())
}

pub fn music_error(py: Python<'_>, message: String) -> PyErr {
    PyErr::from_type(py.get_type::<MusicError>(), message)
}

pub fn rules_error(py: Python<'_>, e: RulesError) -> PyErr {
    match e {
        RulesError::TrackTagNotAllowed(message) => TrackTagNotAllowedError::new_err(message),
        RulesError::MissingConfirmer(message) => MissingConfirmerError::new_err(message),
        RulesError::InvalidReplacementValue(message) => InvalidReplacementValueError::new_err(message),
        RulesError::Cache(e) => cache_error(py, e),
        RulesError::Music(message) => music_error(py, message),
        // The exception that the previewer or the confirmer raised.
        RulesError::Callback(e) => match e.downcast::<PyErr>() {
            Ok(e) => *e,
            Err(e) => PyRuntimeError::new_err(e.to_string()),
        },
    }
}

fn tag_value_to_py(py: Python<'_>, value: &TagValue) -> PyResult<Py<PyAny>> {
    Ok(match value {
        TagValue::None => py.None(),
        TagValue::Str(x) => x.into_pyobject(py)?.into_any().unbind(),
        TagValue::Int(x) => x.into_pyobject(py)?.into_any().unbind(),
        TagValue::Bool(x) => PyBool::new(py, *x).to_owned().into_any().unbind(),
        TagValue::Date(x) => optional_date_or_range_to_py(py, Some(MusicDateOrRange::Date(*x)))?,
        TagValue::DateRange(x) => optional_date_or_range_to_py(py, Some(MusicDateOrRange::Range(*x)))?,
        TagValue::List(x) => x.into_pyobject(py)?.into_any().unbind(),
    })
}

/// The tag, the old value, and the new value of a change.
type PyChange = (&'static str, Py<PyAny>, Py<PyAny>);

fn changes_to_py(py: Python<'_>, changes: &[Change]) -> PyResult<Vec<PyChange>> {
    changes
        .iter()
        .map(|(tag, old, new)| Ok((tag.as_str(), tag_value_to_py(py, old)?, tag_value_to_py(py, new)?)))
        .collect()
}

/// Convert a plan to the dataclasses of `music.rules`, which the previewer takes.
fn plan_to_py<'py>(py: Python<'py>, plan: &MetadataMutationPlan) -> PyResult<Bound<'py, PyAny>> {
    let module = py.import("music.rules")?;
    let audio_tags = py.import("music.audiotags")?.getattr("AudioTags")?;
    let tags_to_py = |tags: &music_core::audiotags::AudioTags| -> PyResult<Bound<'py, PyAny>> {
        audio_tags_to_py(&audio_tags, tags, tags.path.as_path().into_pyobject(py)?.as_any())
    };
    let mut releases = vec![];
    for planned in &plan.releases {
        let track_paths = PyDict::new(py);
        for (track_id, path) in &planned.release.track_paths {
            track_paths.set_item(track_id, path)?;
        }
        let kwargs = PyDict::new(py);
        kwargs.set_item("id", &planned.release.id)?;
        kwargs.set_item("source_path", &planned.release.source_path)?;
        kwargs.set_item("track_paths", track_paths)?;
        kwargs.set_item("disctotal", planned.release.disctotal)?;
        let release = module.getattr("RuleRelease")?.call((), Some(&kwargs))?;

        let kwargs = PyDict::new(py);
        kwargs.set_item("release", release)?;
        kwargs.set_item("release_changes", changes_to_py(py, &planned.release_changes)?)?;
        kwargs.set_item(
            "track_changes",
            planned
                .track_changes
                .iter()
                .map(|(tags, changes)| Ok((tags_to_py(tags)?, changes_to_py(py, changes)?)))
                .collect::<PyResult<Vec<_>>>()?,
        )?;
        kwargs.set_item(
            "tracks_to_write",
            planned
                .tracks_to_write
                .iter()
                .map(tags_to_py)
                .collect::<PyResult<Vec<_>>>()?,
        )?;
        kwargs.set_item("write_datafile", planned.write_datafile)?;
        releases.push(module.getattr("PlannedReleaseChanges")?.call((), Some(&kwargs))?);
    }
    module.getattr("MetadataMutationPlan")?.call1((releases,))
}

/// The arguments of the functions that execute actions: whether to write the changes, and the
/// Python functions that preview the changes and that ask to confirm them.
pub struct Execution<'py> {
    c: Bound<'py, PyAny>,
    dry_run: bool,
    confirm_yes: bool,
    preview: Option<Bound<'py, PyAny>>,
    confirm: Option<Bound<'py, PyAny>>,
}

impl<'py> Execution<'py> {
    pub fn new(
        c: &Bound<'py, PyAny>,
        dry_run: bool,
        confirm_yes: bool,
        preview: Option<Bound<'py, PyAny>>,
        confirm: Option<Bound<'py, PyAny>>,
    ) -> Self {
        Self {
            c: c.clone(),
            dry_run,
            confirm_yes,
            preview,
            confirm,
        }
    }

    /// Run a function that executes actions, without holding the interpreter: the cache update that
    /// follows runs on multiple threads, all of which log through the interpreter.
    pub fn run<E: Send>(
        self,
        config: &Config,
        f: impl FnOnce(&Config, &mut ExecuteOptions<'_>) -> Result<(), E> + Send,
    ) -> Result<(), E> {
        let py = self.c.py();
        let (dry_run, confirm_yes) = (self.dry_run, self.confirm_yes);
        let c = self.c.unbind();
        let preview = self.preview.map(Bound::unbind);
        let confirm = self.confirm.map(Bound::unbind);
        py.detach(move || {
            let mut preview = preview.map(|preview| {
                move |_: &Config, plan: &MetadataMutationPlan| -> Result<(), CallbackError> {
                    Python::attach(|py| {
                        preview.call1(py, (c.clone_ref(py), plan_to_py(py, plan)?))?;
                        Ok(())
                    })
                    .map_err(|e: PyErr| e.into())
                }
            });
            let mut confirm = confirm.map(|confirm| {
                move |num_changes: usize| -> Result<bool, CallbackError> {
                    Python::attach(|py| confirm.call1(py, (num_changes,))?.bind(py).is_truthy())
                        .map_err(|e: PyErr| e.into())
                }
            });
            let mut options = ExecuteOptions {
                dry_run,
                confirm_yes,
                preview: preview.as_mut().map(|f| f as &mut ChangesPreviewer<'_>),
                confirm: confirm.as_mut().map(|f| f as &mut ChangesConfirmer<'_>),
            };
            f(config, &mut options)
        })
    }
}

#[pyfunction]
#[pyo3(signature = (c, *, dry_run=false, confirm_yes=false, preview=None, confirm=None))]
pub fn execute_stored_metadata_rules<'py>(
    c: &Bound<'py, PyAny>,
    dry_run: bool,
    confirm_yes: bool,
    preview: Option<Bound<'py, PyAny>>,
    confirm: Option<Bound<'py, PyAny>>,
) -> PyResult<()> {
    let config = config_with_rules_from_py(c)?;
    Execution::new(c, dry_run, confirm_yes, preview, confirm)
        .run(&config, rules::execute_stored_metadata_rules)
        .map_err(|e| rules_error(c.py(), e))
}

/// This function executes a metadata update rule. It runs in five parts:
///
/// 1. Run a search query on our Full Text Search index. This is far more performant than the SQL
///    LIKE operation; however, it is also less precise. It produces false positives, but should not
///    produce false negatives. So we then run:
/// 2. Read the files returned from the search query and remove all false positives.
/// 3. We then run the actions on each valid matched file and store all the intended changes
///    in-memory. No changes are written to disk.
/// 4. We then prompt the user to confirm the changes, assuming confirm_yes is True.
/// 5. We then flush the intended changes to disk.
#[pyfunction]
#[pyo3(signature = (c, rule, *, dry_run=false, confirm_yes=false, preview=None, confirm=None))]
pub fn execute_metadata_rule<'py>(
    c: &Bound<'py, PyAny>,
    rule: &Bound<'py, PyAny>,
    dry_run: bool,
    confirm_yes: bool,
    preview: Option<Bound<'py, PyAny>>,
    confirm: Option<Bound<'py, PyAny>>,
) -> PyResult<()> {
    let config = crate::cache::config_from_py(c)?;
    let rule = rule_from_py(rule)?;
    Execution::new(c, dry_run, confirm_yes, preview, confirm)
        .run(&config, |c, options| rules::execute_metadata_rule(c, &rule, options))
        .map_err(|e| rules_error(c.py(), e))
}

#[pyfunction]
pub fn matches_pattern(pattern: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<bool> {
    // A boolean matches as `true` or `false`, and any other value that is false as the empty string.
    let value = if let Ok(value) = value.cast::<PyBool>() {
        value.is_true().to_string()
    } else if value.is_truthy()? {
        value.str()?.extract()?
    } else {
        String::new()
    };
    Ok(rules::matches_pattern(&pattern_from_py(pattern)?, &value))
}
