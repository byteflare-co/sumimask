use crate::{mask_bytes, mask_file, Options};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

type Settings = (Vec<String>, Vec<String>, String, bool, String);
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
    let (terms, fields, lang, ocr_all, encoding) = settings;
    let options = Options {
        terms,
        fields,
        lang,
        ocr_all,
        encoding,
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

#[pyfunction]
fn cli(py: Python<'_>, args: Vec<OsString>) -> u8 {
    py.detach(move || crate::cli::run(args))
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(process, m)?)?;
    m.add_function(wrap_pyfunction!(cli, m)?)?;
    Ok(())
}
