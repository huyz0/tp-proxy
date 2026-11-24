//! Validation of each part of the file.

use std::collections::{BTreeMap, BTreeSet};

use tpx_core::capture::parse_rfc3339_millis;
use tpx_core::{LogicalNamespace, PhysicalNamespace, SecretString, TenantId};

use super::file::{CopiesFile, OffsetsOutput, SourceFile, StartFile, StartOrWord, TargetFile};
use super::{ConfigError, Copies, Files, Selector, Start, Target};

pub(super) fn invalid(field: impl Into<String>, why: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        field: field.into(),
        why: why.into(),
    }
}

fn logical(field: &str, s: &str) -> Result<LogicalNamespace, ConfigError> {
    LogicalNamespace::parse(s).map_err(|e| invalid(field, e.to_string()))
}

fn physical(field: &str, s: &str) -> Result<PhysicalNamespace, ConfigError> {
    PhysicalNamespace::parse(s).map_err(|e| invalid(field, e.to_string()))
}

fn distinct_targets<'a>(
    field: &str,
    targets: impl Iterator<Item = &'a LogicalNamespace>,
) -> Result<(), ConfigError> {
    let mut seen = BTreeSet::new();
    for t in targets {
        if !seen.insert(t) {
            return Err(invalid(
                field,
                format!("target {t} named twice; each source needs its own target"),
            ));
        }
    }
    if seen.is_empty() {
        return Err(invalid(field, "names no namespace"));
    }
    Ok(())
}

pub(super) fn selector(s: SourceFile) -> Result<Selector, ConfigError> {
    match s {
        SourceFile {
            tenant: Some(t),
            namespaces: Some(ns),
            physical: None,
        } => {
            let tenant =
                TenantId::parse(&t).map_err(|e| invalid("source.tenant", e.to_string()))?;
            let namespaces = ns
                .iter()
                .map(|(k, v)| {
                    Ok((
                        logical("source.namespaces", k)?,
                        logical("source.namespaces", v)?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, ConfigError>>()?;
            distinct_targets("source.namespaces", namespaces.values())?;
            Ok(Selector::Logical { tenant, namespaces })
        }
        SourceFile {
            tenant: None,
            namespaces: None,
            physical: Some(ns),
        } => {
            let namespaces = ns
                .iter()
                .map(|(k, v)| {
                    Ok((
                        physical("source.physical", k)?,
                        logical("source.physical", v)?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, ConfigError>>()?;
            distinct_targets("source.physical", namespaces.values())?;
            Ok(Selector::Physical { namespaces })
        }
        _ => Err(invalid(
            "source",
            "either {\"tenant\", \"namespaces\"} or {\"physical\"}",
        )),
    }
}

/// Headers that carry a credential, refused in `target.headers` so a token
/// is never in the config itself.
const CREDENTIALS: &[&str] = &["authorization", "proxy-authorization", "cookie"];

fn header_name(field: &str, name: &str) -> Result<String, ConfigError> {
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok {
        return Err(invalid(field, format!("{name:?} is not a header name")));
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("x-tpx-") || ["host", "content-length", "content-type"].contains(&&*lower)
    {
        return Err(invalid(field, format!("{name} is set by the replayer")));
    }
    Ok(lower)
}

fn header_value(field: &str, name: &str, v: &str) -> Result<(), ConfigError> {
    if v.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) {
        return Err(invalid(
            field,
            format!("the value of {name} has a control byte"),
        ));
    }
    Ok(())
}

pub(super) fn target(t: TargetFile, files: &dyn Files) -> Result<Target, ConfigError> {
    let mut headers = Vec::new();
    for (n, v) in t.headers {
        let n = header_name("target.headers", &n)?;
        if CREDENTIALS.contains(&n.as_str()) {
            return Err(invalid(
                "target.headers",
                format!("{n} carries a credential: put it in target.secret_headers"),
            ));
        }
        header_value("target.headers", &n, &v)?;
        headers.push((n, v));
    }
    let mut secret_headers = Vec::new();
    for (n, path) in t.secret_headers {
        let n = header_name("target.secret_headers", &n)?;
        let file_error = |why: String| ConfigError::File {
            path: path.display().to_string(),
            why,
        };
        let bytes = files.read(&path).map_err(file_error)?;
        let mut value =
            SecretString::from_utf8(bytes).map_err(|_| file_error("not UTF-8".into()))?;
        let trimmed = value.expose().trim_end_matches(['\n', '\r']);
        if trimmed.len() != value.expose().len() {
            value = SecretString::new(trimmed.to_owned());
        }
        header_value("target.secret_headers", &n, value.expose())?;
        secret_headers.push((n, value));
    }
    let mut names: Vec<&str> = headers
        .iter()
        .map(|(n, _)| n.as_str())
        .chain(secret_headers.iter().map(|(n, _)| n.as_str()))
        .collect();
    let all = names.len();
    names.sort_unstable();
    names.dedup();
    if names.len() != all {
        return Err(invalid("target", "a header is named twice"));
    }
    Ok(Target {
        headers,
        secret_headers,
    })
}

fn partitions(field: &str, m: BTreeMap<String, i64>) -> Result<BTreeMap<i32, i64>, ConfigError> {
    m.into_iter()
        .map(|(p, o)| {
            let p: i32 = p
                .parse()
                .ok()
                .filter(|p| *p >= 0)
                .ok_or_else(|| invalid(field, format!("{p:?} is not a partition")))?;
            if o < 0 {
                return Err(invalid(field, format!("offset {o} of partition {p}")));
            }
            Ok((p, o))
        })
        .collect()
}

pub(super) fn start(s: StartOrWord, files: &dyn Files) -> Result<Start, ConfigError> {
    match s {
        StartOrWord::Word(w) if w == "earliest" => Ok(Start::Earliest),
        StartOrWord::Word(w) => Err(invalid("start", format!("{w:?}: expected \"earliest\""))),
        StartOrWord::Start(StartFile::Timestamp(t)) => parse_rfc3339_millis(&t)
            .map(Start::Timestamp)
            .ok_or_else(|| invalid("start.timestamp", "RFC 3339 UTC with milliseconds")),
        StartOrWord::Start(StartFile::Offsets(m)) => {
            Ok(Start::Offsets(partitions("start.offsets", m)?))
        }
        StartOrWord::Start(StartFile::OffsetsFile(path)) => {
            let file_error = |why: String| ConfigError::File {
                path: path.display().to_string(),
                why,
            };
            let bytes = files.read(&path).map_err(file_error)?;
            let out: OffsetsOutput =
                serde_json::from_slice(&bytes).map_err(|e| file_error(e.to_string()))?;
            Ok(Start::Offsets(partitions(
                "start.offsets_file",
                out.offsets,
            )?))
        }
    }
}

pub(super) fn copies(c: &CopiesFile) -> Result<Copies, ConfigError> {
    let sources = c
        .sources
        .iter()
        .map(|(k, v)| {
            Ok((
                physical("copies.sources", k)?,
                logical("copies.sources", v)?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>, ConfigError>>()?;
    if !c.enabled && !sources.is_empty() {
        return Err(invalid("copies.sources", "set without copies.enabled"));
    }
    Ok(Copies {
        enabled: c.enabled,
        sources,
    })
}

pub(super) fn job_name(s: &str) -> Result<(), ConfigError> {
    let ok = (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(invalid("job", "1 to 128 of [A-Za-z0-9._-]"))
    }
}

pub(super) fn proxy(s: &str) -> Result<String, ConfigError> {
    let hostport = s
        .strip_prefix("http://")
        .ok_or_else(|| invalid("proxy", "an http:// URL"))?
        .trim_end_matches('/');
    let ok = hostport
        .rsplit_once(':')
        .is_some_and(|(h, p)| !h.is_empty() && !h.contains('/') && p.parse::<u16>().is_ok());
    if ok {
        Ok(hostport.to_owned())
    } else {
        Err(invalid("proxy", "http://host:port"))
    }
}
