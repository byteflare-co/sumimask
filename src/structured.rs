use crate::{detect::Masker, MaskError, Result, MAX_OUTPUT};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::{collections::HashSet, fmt};
use unicode_normalization::UnicodeNormalization;

const INVALID: MaskError = MaskError("invalid or unsupported structured data");
const COLLISION: MaskError = MaskError("duplicate or colliding keys or column names");
const LIMIT: MaskError = MaskError("structured data exceeds limits");

// serde_json::Value normally keeps only the last occurrence of a key. Do not
// silently discard a field before inspecting it, even inside an array.
struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Strict;
        impl<'de> Visitor<'de> for Strict {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a value with unique keys")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut obj = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if obj.len() >= 100_000 || obj.contains_key(&key) {
                        return Err(de::Error::custom("duplicate or excessive keys"));
                    }
                    obj.insert(key, map.next_value::<Unique>()?.0);
                }
                Ok(Unique(Value::Object(obj)))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut arr = Vec::new();
                while let Some(Unique(val)) = seq.next_element()? {
                    if arr.len() >= 100_000 {
                        return Err(de::Error::custom("excessive items"));
                    }
                    arr.push(val);
                }
                Ok(Unique(Value::Array(arr)))
            }
            fn visit_unit<E>(self) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_str<E>(self, s: &str) -> std::result::Result<Unique, E> {
                Ok(Unique(s.into()))
            }
            fn visit_bool<E>(self, x: bool) -> std::result::Result<Unique, E> {
                Ok(Unique(x.into()))
            }
            fn visit_i64<E>(self, x: i64) -> std::result::Result<Unique, E> {
                Ok(Unique(x.into()))
            }
            fn visit_u64<E>(self, x: u64) -> std::result::Result<Unique, E> {
                Ok(Unique(x.into()))
            }
            fn visit_f64<E: de::Error>(self, x: f64) -> std::result::Result<Unique, E> {
                if x.is_finite() {
                    Ok(Unique(x.into()))
                } else {
                    Err(E::custom("non-finite number"))
                }
            }
        }
        deserializer.deserialize_any(Strict)
    }
}

fn field_token(value: &str, kind: &str, m: &mut Masker) -> String {
    if value.trim().is_empty() || value == format!("[{kind}]") {
        value.to_owned()
    } else {
        m.replace(kind)
    }
}

pub(crate) fn mask_cell(value: &str, field: Option<&str>, m: &mut Masker) -> Result<String> {
    if let Some(kind) = field {
        m.observe(value);
        return Ok(field_token(value, kind, m));
    }
    // Long numbers can contain identifiers even in decimal or exponent
    // notation. Account for each replaced scalar exactly once.
    if value.trim().parse::<f64>().is_ok_and(|n| n.abs() >= 1e9) {
        if value.bytes().all(|b| b.is_ascii_digit()) {
            let before = m.counts.clone();
            let masked = m.mask(value)?;
            if masked.starts_with('[') && masked.ends_with(']') && masked.matches('[').count() == 1
            {
                return Ok(masked);
            }
            m.counts = before;
        }
        return Ok(m.replace("ID"));
    }
    m.mask(value)
}

// Whole-value replacement can hide nested review cues. Inspect only the
// subtree being removed, once, while respecting the mapping depth bound.
fn observe_removed(val: &Value, m: &Masker, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(LIMIT);
    }
    match val {
        Value::Object(map) => {
            for (key, value) in map {
                m.observe_key(key);
                observe_removed(value, m, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                observe_removed(item, m, depth + 1)?;
            }
        }
        Value::String(s) => m.observe(s),
        _ => (),
    }
    Ok(())
}

fn transform(val: Value, header: &str, m: &mut Masker, depth: usize) -> Result<Value> {
    if depth > 64 {
        return Err(LIMIT);
    }
    if let Some(kind) = m.field_kind(header) {
        if m.has_policy() {
            observe_removed(&val, m, depth)?;
        }
        return Ok(match val {
            Value::Null => Value::Null,
            Value::String(s) => field_token(&s, kind, m).into(),
            _ => m.replace(kind).into(),
        });
    }
    Ok(match val {
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|v| transform(v, "", m, depth + 1))
                .collect::<Result<_>>()?,
        ),
        Value::Object(obj) => {
            let mut out = Map::new();
            for (key, value) in obj {
                let safe = mask_cell(&key, None, m)?;
                if out.contains_key(&safe) {
                    return Err(COLLISION);
                }
                out.insert(safe, transform(value, &key, m, depth + 1)?);
            }
            Value::Object(out)
        }
        Value::String(s) => Value::String(mask_cell(&s, None, m)?),
        Value::Number(n) => {
            let original = n.to_string();
            let safe = mask_cell(&original, None, m)?;
            if safe == original {
                Value::Number(n)
            } else {
                Value::String(safe)
            }
        }
        other => other,
    })
}

fn toml_json(value: toml::Value, depth: usize) -> Result<Value> {
    use toml::Value as T;
    if depth > 64 {
        return Err(LIMIT);
    }
    Ok(match value {
        T::Table(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, val)| Ok((key, toml_json(val, depth + 1)?)))
                .collect::<Result<_>>()?,
        ),
        T::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| toml_json(item, depth + 1))
                .collect::<Result<_>>()?,
        ),
        T::Datetime(date) => date.to_string().into(),
        T::Float(number) if !number.is_finite() => return Err(INVALID),
        other => serde_json::to_value(other).map_err(|_| INVALID)?,
    })
}

fn one(input: &str, fmt: &str, m: &mut Masker) -> Result<String> {
    let value = match fmt {
        "yaml" => {
            let mut opt = serde_saphyr::Options::default();
            if let Some(budget) = opt.budget.as_mut() {
                budget.max_depth = 48;
                budget.max_aliases = 0;
                budget.max_anchors = 0;
                budget.max_events = 200_000;
                budget.max_documents = 1;
            }
            opt.reject_unsupported_tags = true;
            opt.leading_zero_numbers_as_strings = true;
            opt.merge_keys = serde_saphyr::MergeKeyPolicy::Error;
            serde_saphyr::from_str_with_options::<Value>(input, opt).map_err(|_| INVALID)?
        }
        "toml" => {
            let t = toml::from_str::<toml::Value>(input).map_err(|_| INVALID)?;
            toml_json(t, 0)?
        }
        _ => {
            serde_json::from_str::<Unique>(input)
                .map_err(|_| INVALID)?
                .0
        }
    };
    serde_json::to_string(&transform(value, "", m, 0)?).map_err(|_| INVALID)
}

pub(crate) fn mappings(input: &str, fmt: &str, m: &mut Masker) -> Result<String> {
    if input.trim().is_empty() {
        return Err(INVALID);
    }
    if fmt != "jsonl" {
        return one(input, fmt, m);
    }
    let mut out = String::new();
    for line in input.lines() {
        out.push_str(&one(line, "json", m)?);
        out.push('\n');
        if out.len() > MAX_OUTPUT {
            return Err(LIMIT);
        }
    }
    Ok(out)
}

// The csv crate intentionally accepts unbalanced quotes. Require unambiguous
// field boundaries so a broken record cannot shift data out of a protected column.
fn check_quotes(bytes: &[u8], sep: u8) -> Result<()> {
    enum State {
        Start,
        Plain,
        Quoted,
        Closed,
    }
    use State::*;
    let mut state = Start;
    for &b in bytes {
        state = match (state, b) {
            (Start | Closed, b'"') => Quoted,
            (Quoted, b'"') => Closed,
            (Quoted, _) => Quoted,
            (_, x) if x == sep || matches!(x, b'\r' | b'\n') => Start,
            (Closed, _) | (Plain, b'"') => return Err(INVALID),
            _ => Plain,
        }
    }
    if matches!(state, Quoted) {
        return Err(INVALID);
    }
    Ok(())
}

fn safe_for_sheet(value: &str) -> bool {
    let first = value.nfkc().find(|c| {
        !c.is_whitespace()
            && !c.is_control()
            && !matches!(c, '\u{feff}' | '\u{200b}'..='\u{200f}' | '\u{2060}')
    });
    value.trim() == "-"
        || !matches!(first, Some('=' | '+' | '-' | '@'))
        || value.trim().parse::<f64>().is_ok_and(f64::is_finite)
}

pub(crate) fn table(input: &str, sep: u8, m: &mut Masker) -> Result<String> {
    check_quotes(input.as_bytes(), sep)?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(sep)
        .has_headers(false)
        .from_reader(input.as_bytes());
    let mut writer = csv::WriterBuilder::new()
        .delimiter(sep)
        .from_writer(Vec::new());
    let mut headers = None::<Vec<Option<&'static str>>>;
    let mut total = 0usize;
    for row in reader.records() {
        let row = row.map_err(|_| INVALID)?;
        total += row.len();
        if row.len() > 4096 || total > 500_000 {
            return Err(LIMIT);
        }
        let mut out = Vec::with_capacity(row.len());
        for (idx, value) in row.iter().enumerate() {
            let header = headers.as_ref().and_then(|h| h[idx]);
            let masked = mask_cell(value, header, m)?;
            if !safe_for_sheet(&masked) {
                return Err(MaskError("unsafe spreadsheet formula"));
            }
            out.push(masked);
        }
        if headers.is_none() {
            if out.iter().collect::<HashSet<_>>().len() != out.len() {
                return Err(COLLISION);
            }
            headers = Some(row.iter().map(|name| m.field_kind(name)).collect());
        }
        writer.write_record(out).map_err(|_| INVALID)?;
        if writer.get_ref().len() > MAX_OUTPUT {
            return Err(LIMIT);
        }
    }
    if headers.is_none() {
        return Err(INVALID);
    }
    String::from_utf8(writer.into_inner().map_err(|_| INVALID)?).map_err(|_| INVALID)
}
