//! Bindings for `music_core::rule_parser`.
//!
//! The rules stay Python dataclasses, which are converted to and from the rules of `music_core`.

use music_core::rule_parser::{
    self, Action, ActionBehavior, AddAction, CopyAction, Matcher, MatcherExpression, Pattern, ReplaceAction, Rule,
    SedAction, SedPattern, SplitAction, Tag,
};
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyType};

use crate::common::{MusicExpectedError, set_python_module};

create_exception!(_rust, InvalidRuleError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    set_python_module(&py.get_type::<InvalidRuleError>(), "music.rule_parser")
}

fn module(py: Python<'_>) -> PyResult<Bound<'_, PyModule>> {
    py.import("music.rule_parser")
}

pub fn invalid_rule_error(py: Python<'_>, e: rule_parser::InvalidRuleError) -> PyErr {
    match e {
        rule_parser::InvalidRuleError::Invalid(message) => InvalidRuleError::new_err(message),
        // The syntax error is a Python class, because it formats itself for the command line.
        rule_parser::InvalidRuleError::Syntax(e) => {
            let raise = || -> PyResult<PyErr> {
                let kwargs = PyDict::new(py);
                kwargs.set_item("rule_name", e.rule_name)?;
                kwargs.set_item("rule", e.rule)?;
                kwargs.set_item("index", e.index)?;
                kwargs.set_item("feedback", e.feedback)?;
                let error = module(py)?.getattr("RuleSyntaxError")?.call((), Some(&kwargs))?;
                Ok(PyErr::from_value(error))
            };
            raise().unwrap_or_else(|e| e)
        }
    }
}

fn tags_to_py(tags: &[Tag]) -> Vec<&'static str> {
    tags.iter().map(|t| t.as_str()).collect()
}

fn tag_from_py(tag: &Bound<'_, PyAny>) -> PyResult<Tag> {
    let name: String = tag.extract()?;
    Tag::parse(&name).ok_or_else(|| PyValueError::new_err(format!("Unknown tag {name}")))
}

fn tags_from_py(tags: &Bound<'_, PyAny>) -> PyResult<Vec<Tag>> {
    tags.try_iter()?.map(|tag| tag_from_py(&tag?)).collect()
}

fn pattern_to_py<'py>(m: &Bound<'py, PyModule>, pattern: &Pattern) -> PyResult<Bound<'py, PyAny>> {
    let kwargs = PyDict::new(m.py());
    // The needle is set afterwards: the constructor parses the anchors out of a needle.
    kwargs.set_item("needle", "")?;
    kwargs.set_item("strict_start", pattern.strict_start)?;
    kwargs.set_item("strict_end", pattern.strict_end)?;
    kwargs.set_item("case_insensitive", pattern.case_insensitive)?;
    let object = m.getattr("Pattern")?.call((), Some(&kwargs))?;
    object.setattr("needle", &pattern.needle)?;
    Ok(object)
}

pub fn pattern_from_py(pattern: &Bound<'_, PyAny>) -> PyResult<Pattern> {
    Ok(Pattern {
        needle: pattern.getattr("needle")?.extract()?,
        strict_start: pattern.getattr("strict_start")?.extract()?,
        strict_end: pattern.getattr("strict_end")?.extract()?,
        case_insensitive: pattern.getattr("case_insensitive")?.extract()?,
    })
}

pub fn matcher_expression_to_py<'py>(
    m: &Bound<'py, PyModule>,
    matcher: &MatcherExpression,
) -> PyResult<Bound<'py, PyAny>> {
    let operands_to_py = |operands: &[MatcherExpression]| -> PyResult<Vec<Bound<'py, PyAny>>> {
        operands.iter().map(|x| matcher_expression_to_py(m, x)).collect()
    };
    match matcher {
        MatcherExpression::Matcher(x) => m
            .getattr("Matcher")?
            .call1((tags_to_py(&x.tags), pattern_to_py(m, &x.pattern)?)),
        MatcherExpression::And(operands) => m.getattr("MatcherAnd")?.call1((operands_to_py(operands)?,)),
        MatcherExpression::Or(operands) => m.getattr("MatcherOr")?.call1((operands_to_py(operands)?,)),
        MatcherExpression::Not(operand) => m.getattr("MatcherNot")?.call1((matcher_expression_to_py(m, operand)?,)),
    }
}

/// The name of the class of a rule dataclass, which tells the variants of a union apart.
fn class_name(object: &Bound<'_, PyAny>) -> PyResult<String> {
    object.get_type().name()?.extract()
}

fn matcher_from_py(matcher: &Bound<'_, PyAny>) -> PyResult<Matcher> {
    Ok(Matcher {
        tags: tags_from_py(&matcher.getattr("tags")?)?,
        pattern: pattern_from_py(&matcher.getattr("pattern")?)?,
    })
}

pub fn matcher_expression_from_py(matcher: &Bound<'_, PyAny>) -> PyResult<MatcherExpression> {
    let operands_from_py = || -> PyResult<Vec<MatcherExpression>> {
        matcher
            .getattr("operands")?
            .try_iter()?
            .map(|x| matcher_expression_from_py(&x?))
            .collect()
    };
    Ok(match class_name(matcher)?.as_str() {
        "Matcher" => MatcherExpression::Matcher(matcher_from_py(matcher)?),
        "MatcherAnd" => MatcherExpression::And(operands_from_py()?),
        "MatcherOr" => MatcherExpression::Or(operands_from_py()?),
        "MatcherNot" => MatcherExpression::Not(Box::new(matcher_expression_from_py(&matcher.getattr("operand")?)?)),
        name => return Err(PyValueError::new_err(format!("{name} is not a matcher expression"))),
    })
}

fn sed_action_to_py<'py>(m: &Bound<'py, PyModule>, sed: &SedAction) -> PyResult<Bound<'py, PyAny>> {
    let src = m.py().import("re")?.call_method1("compile", (&sed.src.pattern,))?;
    m.getattr("SedAction")?.call1((src, &sed.dst))
}

fn sed_action_from_py(sed: &Bound<'_, PyAny>) -> PyResult<SedAction> {
    let pattern: String = sed.getattr("src")?.getattr("pattern")?.extract()?;
    Ok(SedAction {
        src: SedPattern::compile(&pattern)
            .map_err(|e| InvalidRuleError::new_err(format!("Failed to compile the sed pattern {pattern}: {e}")))?,
        dst: sed.getattr("dst")?.extract()?,
    })
}

pub fn action_to_py<'py>(m: &Bound<'py, PyModule>, action: &Action) -> PyResult<Bound<'py, PyAny>> {
    let behavior = match &action.behavior {
        ActionBehavior::Replace(x) => m.getattr("ReplaceAction")?.call1((&x.replacement,))?,
        ActionBehavior::Sed(x) => sed_action_to_py(m, x)?,
        ActionBehavior::Split(x) => m.getattr("SplitAction")?.call1((&x.delimiter,))?,
        ActionBehavior::Add(x) => m.getattr("AddAction")?.call1((&x.value,))?,
        ActionBehavior::Delete => m.getattr("DeleteAction")?.call0()?,
        ActionBehavior::Copy(x) => m.getattr("CopyAction")?.call1((
            x.source.as_str(),
            x.sed.as_ref().map(|sed| sed_action_to_py(m, sed)).transpose()?,
        ))?,
    };
    let pattern = action.pattern.as_ref().map(|p| pattern_to_py(m, p)).transpose()?;
    m.getattr("Action")?
        .call1((tags_to_py(&action.tags), behavior, pattern))
}

pub fn action_from_py(action: &Bound<'_, PyAny>) -> PyResult<Action> {
    let behavior = action.getattr("behavior")?;
    let behavior = match class_name(&behavior)?.as_str() {
        "ReplaceAction" => ActionBehavior::Replace(ReplaceAction {
            replacement: behavior.getattr("replacement")?.extract()?,
        }),
        "SedAction" => ActionBehavior::Sed(sed_action_from_py(&behavior)?),
        "SplitAction" => ActionBehavior::Split(SplitAction {
            delimiter: behavior.getattr("delimiter")?.extract()?,
        }),
        "AddAction" => ActionBehavior::Add(AddAction {
            value: behavior.getattr("value")?.extract()?,
        }),
        "DeleteAction" => ActionBehavior::Delete,
        "CopyAction" => {
            let sed = behavior.getattr("sed")?;
            ActionBehavior::Copy(CopyAction {
                source: tag_from_py(&behavior.getattr("source")?)?,
                sed: if sed.is_none() {
                    None
                } else {
                    Some(sed_action_from_py(&sed)?)
                },
            })
        }
        name => return Err(PyValueError::new_err(format!("{name} is not an action behavior"))),
    };
    let pattern = action.getattr("pattern")?;
    Ok(Action {
        tags: tags_from_py(&action.getattr("tags")?)?,
        behavior,
        pattern: if pattern.is_none() {
            None
        } else {
            Some(pattern_from_py(&pattern)?)
        },
    })
}

pub fn actions_from_py(actions: &Bound<'_, PyAny>) -> PyResult<Vec<Action>> {
    actions.try_iter()?.map(|x| action_from_py(&x?)).collect()
}

pub fn rule_to_py<'py>(m: &Bound<'py, PyModule>, rule: &Rule) -> PyResult<Bound<'py, PyAny>> {
    let kwargs = PyDict::new(m.py());
    kwargs.set_item("matcher", matcher_expression_to_py(m, &rule.matcher)?)?;
    kwargs.set_item(
        "actions",
        rule.actions
            .iter()
            .map(|x| action_to_py(m, x))
            .collect::<PyResult<Vec<_>>>()?,
    )?;
    kwargs.set_item(
        "ignore",
        rule.ignore
            .iter()
            .map(|x| matcher_expression_to_py(m, x))
            .collect::<PyResult<Vec<_>>>()?,
    )?;
    m.getattr("Rule")?.call((), Some(&kwargs))
}

pub fn rule_from_py(rule: &Bound<'_, PyAny>) -> PyResult<Rule> {
    Ok(Rule {
        matcher: matcher_expression_from_py(&rule.getattr("matcher")?)?,
        actions: actions_from_py(&rule.getattr("actions")?)?,
        ignore: rule
            .getattr("ignore")?
            .try_iter()?
            .map(|x| matcher_expression_from_py(&x?))
            .collect::<PyResult<_>>()?,
    })
}

/// `Matcher.parse`.
#[pyfunction]
#[pyo3(signature = (cls, raw, *, rule_name="matcher"))]
pub fn matcher_parse<'py>(cls: &Bound<'py, PyType>, raw: &str, rule_name: &str) -> PyResult<Bound<'py, PyAny>> {
    let py = cls.py();
    let matcher = Matcher::parse(raw, rule_name).map_err(|e| invalid_rule_error(py, e))?;
    matcher_expression_to_py(&module(py)?, &matcher)
}

/// `Action.parse`.
#[pyfunction]
#[pyo3(signature = (cls, raw, action_number=None, matcher=None))]
pub fn action_parse<'py>(
    cls: &Bound<'py, PyType>,
    raw: &str,
    action_number: Option<usize>,
    matcher: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = cls.py();
    let matcher = matcher.map(matcher_expression_from_py).transpose()?;
    let action = Action::parse(raw, action_number, matcher.as_ref()).map_err(|e| invalid_rule_error(py, e))?;
    action_to_py(&module(py)?, &action)
}

/// `Rule.parse`.
#[pyfunction]
#[pyo3(signature = (cls, matcher, actions, ignore=None))]
pub fn rule_parse<'py>(
    cls: &Bound<'py, PyType>,
    matcher: &str,
    actions: Vec<String>,
    ignore: Option<Vec<String>>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = cls.py();
    let rule = Rule::parse(matcher, &actions, &ignore.unwrap_or_default()).map_err(|e| invalid_rule_error(py, e))?;
    rule_to_py(&module(py)?, &rule)
}

/// `Pattern.__str__`.
#[pyfunction]
pub fn pattern_str(pattern: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(pattern_from_py(pattern)?.to_string())
}

/// `Matcher.__str__`, `MatcherAnd.__str__`, `MatcherOr.__str__`, and `MatcherNot.__str__`.
#[pyfunction]
pub fn matcher_expression_str(matcher: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(matcher_expression_from_py(matcher)?.to_string())
}

/// `Action.__str__`.
#[pyfunction]
pub fn action_str(action: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(action_from_py(action)?.to_string())
}

/// `Rule.__str__`.
#[pyfunction]
pub fn rule_str(rule: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(rule_from_py(rule)?.to_string())
}

fn extend_matchers<'py>(
    matcher: &Bound<'py, PyAny>,
    include_negated: bool,
    negated: bool,
    matchers: &Bound<'py, PyList>,
) -> PyResult<()> {
    match class_name(matcher)?.as_str() {
        "Matcher" => {
            if include_negated || !negated {
                matchers.append(matcher)?;
            }
        }
        "MatcherNot" => extend_matchers(&matcher.getattr("operand")?, include_negated, !negated, matchers)?,
        _ => {
            for operand in matcher.getattr("operands")?.try_iter()? {
                extend_matchers(&operand?, include_negated, negated, matchers)?;
            }
        }
    }
    Ok(())
}

/// List the `Matcher`s of a matcher expression. Unset `include_negated` to leave out the matchers
/// that select what they do _not_ match: the ones under an odd number of `not`s.
#[pyfunction]
#[pyo3(signature = (matcher, *, include_negated=true))]
pub fn list_matchers<'py>(matcher: &Bound<'py, PyAny>, include_negated: bool) -> PyResult<Bound<'py, PyList>> {
    let matchers = PyList::empty(matcher.py());
    extend_matchers(matcher, include_negated, false, &matchers)?;
    Ok(matchers)
}
