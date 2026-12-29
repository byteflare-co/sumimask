use crate::{mask_bytes, mask_file, Options};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

type Settings = (Vec<String>, Vec<String>, String, bool, String, bool);
type Response = (String, String, BTreeMap<String, usize>, Vec<&'static str>);

#[pyfunction]
#[pyo3(signature = (data, path, format, settings))]
fn process(
    py: Python<'_>,
    data: Option<&[u8]>,
    path: Option<PathBuf>,
    format: Option<&str>,
    settings: Settings,
) -> PyResult<Response> {
    let (terms, fields, lang, ocr_all, encoding, strict) = settings;
    let options = Options {
        terms,
        fields,
        lang,
        ocr_all,
        encoding,
        strict,
    };
    let result = py
        .detach(move || match (data, path) {
            (Some(bytes), None) => mask_bytes(bytes, format.unwrap_or("txt"), &options),
            (None, Some(file)) => mask_file(file, format, &options),
            _ => Err(crate::MaskError("provide one input")),
        })
        .map_err(|e| PyValueError::new_err(e.0))?;
    Ok((result.text, result.format, result.counts, result.warnings))
}

type RedactSettings = (Vec<String>, Vec<String>, String, bool, bool);
type RedactResponse = (
    Option<Vec<u8>>,
    &'static str,
    BTreeMap<String, usize>,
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
    let (terms, fields, lang, strict, whole_line) = settings;
    let options = Options {
        terms,
        fields,
        lang,
        strict,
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
    Ok((bytes, report.format, report.counts, report.warnings))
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
