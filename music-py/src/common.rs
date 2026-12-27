//! Bindings for `music_core::common`.

use std::borrow::Cow;

use music_core::common;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString};

/// Normalize to NFC. Unicode can encode the same text in multiple ways: "é" is one codepoint in NFC
/// and an "e" plus a combining accent in NFD. They look identical but compare unequal, so normalize
/// all text that is compared against metadata.
#[pyfunction]
pub fn normalize_unicode<'py>(x: Bound<'py, PyString>) -> PyResult<Bound<'py, PyString>> {
    let normalized = match x.to_str() {
        Ok(s) => match common::normalize_unicode(s) {
            Cow::Borrowed(_) => None,
            Cow::Owned(normalized) => Some(PyString::new(x.py(), &normalized)),
        },
        // Python decodes the undecodable bytes of a filename into lone surrogates, which Rust strings
        // cannot hold.
        Err(_) => Some(normalize_unicode_with_surrogates(&x)?),
    };
    Ok(normalized.unwrap_or(x))
}

/// Normalize the text between the lone surrogates and keep the surrogates. A surrogate neither
/// decomposes nor combines with its neighbors, so this equals normalizing the whole string.
fn normalize_unicode_with_surrogates<'py>(x: &Bound<'py, PyString>) -> PyResult<Bound<'py, PyString>> {
    let encoded = x
        .call_method1("encode", ("utf-8", "surrogatepass"))?
        .cast_into::<PyBytes>()?;
    let mut rest = encoded.as_bytes();
    let mut normalized = Vec::with_capacity(rest.len());
    while !rest.is_empty() {
        let valid = match std::str::from_utf8(rest) {
            Ok(valid) => valid,
            Err(e) => std::str::from_utf8(&rest[..e.valid_up_to()]).expect("validated by the failed decode"),
        };
        normalized.extend_from_slice(common::normalize_unicode(valid).as_bytes());
        // Whatever stops the decode is a surrogate, which surrogatepass encodes into three bytes.
        let surrogate_end = (valid.len() + 3).min(rest.len());
        normalized.extend_from_slice(&rest[valid.len()..surrogate_end]);
        rest = &rest[surrogate_end..];
    }
    let decoded = PyBytes::new(x.py(), &normalized).call_method1("decode", ("utf-8", "surrogatepass"))?;
    Ok(decoded.cast_into::<PyString>()?)
}
