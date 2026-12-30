use crate::{mask_bytes, mask_file, Options, Policy};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyString, PyStringMethods},
};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

type Settings = (
    Vec<String>,
    Vec<String>,
    String,
    bool,
    String,
    bool,
    Option<Py<PyString>>,
);
type Response = (
    String,
    String,
    BTreeMap<String, usize>,
    Vec<&'static str>,
    Option<&'static str>,
    Vec<&'static str>,
);

fn parse_policy(py: Python<'_>, policy: Option<Py<PyString>>) -> PyResult<Option<Policy>> {
    let Some(policy) = policy else {
        return Ok(None);
    };
    let invalid = || PyValueError::new_err("unsupported policy");
    let policy = policy.bind(py).to_str().map_err(|_| invalid())?;
    policy.parse().map(Some).map_err(|_| invalid())
}

#[pyfunction]
#[pyo3(signature = (data, path, format, settings))]
fn process(
    py: Python<'_>,
    data: Option<&[u8]>,
    path: Option<PathBuf>,
    format: Option<&str>,
    settings: Settings,
) -> PyResult<Response> {
    let (terms, fields, lang, ocr_all, encoding, strict, policy) = settings;
    let options = Options {
        terms,
        fields,
        lang,
        ocr_all,
        encoding,
        strict,
        policy: parse_policy(py, policy)?,
    };
    let result = py
        .detach(move || match (data, path) {
            (Some(bytes), None) => mask_bytes(bytes, format.unwrap_or("txt"), &options),
            (None, Some(file)) => mask_file(file, format, &options),
            _ => Err(crate::MaskError("provide one input")),
        })
        .map_err(|e| PyValueError::new_err(e.0))?;
    Ok((
        result.text,
        result.format,
        result.counts,
        result.warnings,
        result.policy.map(|policy| policy.as_str()),
        result.review.unwrap_or_default(),
    ))
}

type RedactSettings = (
    Vec<String>,
    Vec<String>,
    String,
    bool,
    bool,
    Option<Py<PyString>>,
);
type RedactResponse = (
    Option<Vec<u8>>,
    &'static str,
    BTreeMap<String, usize>,
    Vec<&'static str>,
    Option<&'static str>,
    Vec<&'static str>,
);
#[pyfunction]
#[pyo3(signature = (data, path, format, output, settings))]
fn redact(
    py: Python<'_>,
    data: Option<&[u8]>,
    path: Option<PathBuf>,
    format: Option<&str>,
    output: Option<PathBuf>,
    settings: RedactSettings,
) -> PyResult<RedactResponse> {
    let (terms, fields, lang, strict, whole_line, policy) = settings;
    let options = Options {
        terms,
        fields,
        lang,
        strict,
        policy: parse_policy(py, policy)?,
        ..Options::default()
    };
    let (bytes, report) = py
        .detach(move || match (data, path, format, output) {
            (Some(bytes), None, Some(fmt), None) => {
                crate::redact_bytes(bytes, fmt, &options, whole_line)
                    .map(|(bytes, r)| (Some(bytes), r))
            }
            (None, Some(source), None, Some(dest)) => {
                crate::redact_file(source, dest, &options, whole_line).map(|r| (None, r))
            }
            _ => Err(crate::MaskError("provide one redaction input")),
        })
        .map_err(|e| PyValueError::new_err(e.0))?;
    Ok((
        bytes,
        report.format,
        report.counts,
        report.warnings,
        report.policy.map(|policy| policy.as_str()),
        report.review.unwrap_or_default(),
    ))
}

#[pyfunction]
fn cli(py: Python<'_>, args: Vec<OsString>) -> u8 {
    py.detach(move || crate::cli::run(args))
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(process, m)?)?;
    m.add_function(wrap_pyfunction!(cli, m)?)?;
    m.add_function(wrap_pyfunction!(redact, m)?)?;
    Ok(())
}
