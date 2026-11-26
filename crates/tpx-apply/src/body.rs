//! A captured body made ready to send again. The proxy owns the
//! `encryption` (and an async copy's `dest_encryption`) member and refuses
//! a client that sends one, so both are removed and the proxy injects the
//! target's. Every other member is copied as captured: the scanner reports
//! each top-level member's value span, and the body is rebuilt from those
//! spans, never re-serialised, so numbers and vectors replay exactly. Only
//! the separators around a removed member are rewritten, and an opted-in
//! copy's renamed source is written by `serde_json`.

use std::collections::BTreeMap;
use std::sync::Arc;

use tpx_core::{LogicalNamespace, PhysicalNamespace, Route};
use tpx_json::{Rules, Scanner};

/// Members the proxy injects, removed before sending.
pub const STRIPPED: [&str; 2] = ["encryption", "dest_encryption"];

/// Members naming a source namespace: a record carrying one depends on the
/// source's state.
pub const SOURCE_KEYS: [&str; 3] = [
    "copy_from_namespace",
    "branch_from_namespace",
    "source_namespace",
];

/// Members that make a write's effect depend on what the namespace holds.
pub const CONDITIONAL_KEYS: [&str; 5] = [
    "upsert_condition",
    "patch_condition",
    "delete_condition",
    "patch_by_filter",
    "delete_by_filter",
];

/// Why a body cannot be sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BodyError {
    /// Not one JSON object.
    #[error("invalid body: {0}")]
    Invalid(String),
    /// An opted-in copy names a source the job does not map.
    #[error("copy source {0} is not in copies.sources")]
    UnmappedSource(String),
}

/// A body ready to send.
#[derive(Clone, PartialEq, Eq)]
pub struct Shaped {
    /// The bytes to send.
    pub body: Vec<u8>,
    /// The record copies or branches from another namespace.
    pub depends_on_source: bool,
    /// The conditional members it carries, in [`CONDITIONAL_KEYS`] order.
    pub conditional: Vec<&'static str>,
}

impl std::fmt::Debug for Shaped {
    // The body is tenant data: its length only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shaped")
            .field("len", &self.body.len())
            .field("depends_on_source", &self.depends_on_source)
            .field("conditional", &self.conditional)
            .finish()
    }
}

/// One top-level member: where its text begins (after the previous
/// member's value), where its value begins and ends.
struct Member {
    name: String,
    begin: usize,
    value: (usize, usize),
}

fn offset(n: u64) -> Result<usize, BodyError> {
    usize::try_from(n).map_err(|_| BodyError::Invalid("body too large".into()))
}

fn members(body: &[u8]) -> Result<(usize, Vec<Member>), BodyError> {
    let invalid = |e: tpx_json::ScanError| BodyError::Invalid(e.to_string());
    let mut s = Scanner::new(Arc::new(Rules::default()));
    let out = s.feed(body).map_err(invalid)?;
    let mut spans = Vec::new();
    for k in out.keys() {
        spans.push((
            k.name.to_owned(),
            offset(k.value.start)?,
            offset(k.value.end)?,
        ));
    }
    s.finish().map_err(invalid)?;
    // The scanner accepted one object, so its first byte is the brace.
    let open = body
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .ok_or_else(|| BodyError::Invalid("body is empty".into()))?;
    let mut begin = open + 1;
    let mut list = Vec::with_capacity(spans.len());
    for (name, start, end) in spans {
        list.push(Member {
            name,
            begin,
            value: (start, end),
        });
        begin = end;
    }
    Ok((open, list))
}

/// The member's own text, `"key": value`, without the comma and
/// whitespace before it.
fn core(body: &[u8], m: &Member) -> usize {
    let mut i = m.begin;
    while i < m.value.0 && (body[i].is_ascii_whitespace() || body[i] == b',') {
        i += 1;
    }
    i
}

fn is_null(v: &[u8]) -> bool {
    v == b"null"
}

/// The opted-in copy's source value, mapped to the target's logical name.
fn map_source(
    v: &[u8],
    sources: &BTreeMap<PhysicalNamespace, LogicalNamespace>,
) -> Result<Vec<u8>, BodyError> {
    let invalid = |e: serde_json::Error| BodyError::Invalid(e.to_string());
    let map_name = |name: &str| {
        PhysicalNamespace::parse(name)
            .ok()
            .and_then(|p| sources.get(&p))
            .map(|l| l.as_str().to_owned())
            .ok_or_else(|| BodyError::UnmappedSource(name.to_owned()))
    };
    let mut value: serde_json::Value = serde_json::from_slice(v).map_err(invalid)?;
    match &mut value {
        serde_json::Value::String(s) => *s = map_name(s)?,
        serde_json::Value::Object(o) => match o.get_mut("source_namespace") {
            Some(serde_json::Value::String(s)) => *s = map_name(s)?,
            _ => return Err(BodyError::Invalid("a copy source without a name".into())),
        },
        _ => {
            return Err(BodyError::Invalid(
                "a copy source that is not a name".into(),
            ));
        }
    }
    serde_json::to_vec(&value).map_err(invalid)
}

/// The source namespaces a client body names, in order, each once: the
/// string value of a [`SOURCE_KEYS`] member, or its object's
/// `source_namespace`. Null members name none. A route that is not
/// scanned names none.
///
/// # Errors
///
/// A body that is not one JSON object, or a source that is not a name.
pub fn sources(route: Route, body: &[u8]) -> Result<Vec<String>, BodyError> {
    if !route.scans_body() {
        return Ok(Vec::new());
    }
    let (_, list) = members(body)?;
    let mut out: Vec<String> = Vec::new();
    for m in &list {
        let value = &body[m.value.0..m.value.1];
        if !SOURCE_KEYS.contains(&m.name.as_str()) || is_null(value) {
            continue;
        }
        let v: serde_json::Value =
            serde_json::from_slice(value).map_err(|e| BodyError::Invalid(e.to_string()))?;
        let name = match &v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Object(o) => o
                .get("source_namespace")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            _ => None,
        }
        .ok_or_else(|| BodyError::Invalid("a copy source that is not a name".into()))?;
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(out)
}

/// Make `body`, captured on `route`, ready to send. `sources` is the
/// job's copy map when copies are enabled, else `None`, and then a copy's
/// source values are left as captured (the caller skips the record).
///
/// # Errors
///
/// A write or async copy body that is not one JSON object, or an
/// opted-in copy whose source is not mapped.
pub fn reshape(
    route: Route,
    body: &[u8],
    sources: Option<&BTreeMap<PhysicalNamespace, LogicalNamespace>>,
) -> Result<Shaped, BodyError> {
    if !route.scans_body() {
        return Ok(Shaped {
            body: body.to_vec(),
            depends_on_source: false,
            conditional: Vec::new(),
        });
    }
    let (open, list) = members(body)?;
    let mut depends = route == Route::AsyncCopy;
    let mut conditional = Vec::new();
    let mut changes = false;
    for m in &list {
        let value = &body[m.value.0..m.value.1];
        let name = m.name.as_str();
        changes |= STRIPPED.contains(&name);
        if SOURCE_KEYS.contains(&name) && !is_null(value) {
            depends = true;
            changes |= sources.is_some();
        }
        if let Some(c) = CONDITIONAL_KEYS.iter().find(|c| **c == name)
            && !is_null(value)
            && !conditional.contains(c)
        {
            conditional.push(*c);
        }
    }
    conditional.sort_by_key(|c| CONDITIONAL_KEYS.iter().position(|k| k == c));
    let body = if changes {
        rebuild(body, open, &list, sources)?
    } else {
        body.to_vec()
    };
    Ok(Shaped {
        body,
        depends_on_source: depends,
        conditional,
    })
}

/// `body` without its stripped members and with opted-in sources mapped.
/// A member's leading whitespace is not kept; every value is.
fn rebuild(
    body: &[u8],
    open: usize,
    list: &[Member],
    sources: Option<&BTreeMap<PhysicalNamespace, LogicalNamespace>>,
) -> Result<Vec<u8>, BodyError> {
    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(&body[..=open]);
    let mut first = true;
    for m in list {
        if STRIPPED.contains(&m.name.as_str()) {
            continue;
        }
        if !first {
            out.push(b',');
        }
        first = false;
        out.extend_from_slice(&body[core(body, m)..m.value.0]);
        let value = &body[m.value.0..m.value.1];
        match sources {
            Some(map) if SOURCE_KEYS.contains(&m.name.as_str()) && !is_null(value) => {
                out.extend_from_slice(&map_source(value, map)?);
            }
            _ => out.extend_from_slice(value),
        }
    }
    let tail = list.last().map_or(open + 1, |m| m.value.1);
    out.extend_from_slice(&body[tail..]);
    Ok(out)
}

#[cfg(test)]
#[path = "body_tests.rs"]
mod tests;
