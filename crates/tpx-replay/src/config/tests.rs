use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use tpx_core::capture::parse_rfc3339_millis;

use super::*;

// Keeps `expose()` out of the assertion macros (`xtask secrets`).
fn is(v: &SecretString, want: &str) -> bool {
    v.expose() == want
}

/// Files from a map, so no test touches the disk.
struct Map(BTreeMap<PathBuf, Vec<u8>>);

impl Files for Map {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        self.0
            .get(path)
            .cloned()
            .ok_or_else(|| "No such file or directory".into())
    }
}

fn files() -> Map {
    Map(BTreeMap::from([
        (
            PathBuf::from("/run/secrets/token"),
            b"Bearer client-token-91c2\n".to_vec(),
        ),
        (
            PathBuf::from("/tmp/offsets.json"),
            br#"{"offsets":{"0":120,"3":7}}"#.to_vec(),
        ),
    ]))
}

fn minimal() -> Value {
    json!({
        "job": "acme-orders",
        "proxy": "http://envoy:10000",
        "source": {"tenant": "acme", "namespaces": {"orders": "orders_copy"}},
    })
}

fn parse(v: &Value) -> Result<Job, ConfigError> {
    Job::parse_with(&v.to_string(), &files())
}

fn with(mut v: Value, path: &[&str], x: Value) -> Value {
    let mut at = &mut v;
    for p in &path[..path.len() - 1] {
        at = &mut at[*p];
    }
    at[path[path.len() - 1]] = x;
    v
}

fn refused(v: &Value) -> String {
    parse(v).unwrap_err().to_string()
}

#[test]
fn a_minimal_job_takes_every_default() {
    let j = parse(&minimal()).unwrap();
    assert_eq!(j.group(), "tpx-replay.acme-orders");
    assert_eq!(
        (j.brokers.as_str(), j.topic.as_str()),
        ("localhost:9092", "tpx.mutations")
    );
    assert_eq!(j.proxy, "envoy:10000");
    assert_eq!(j.start, Start::Earliest);
    assert_eq!(j.stop, Stop::Now);
    assert_eq!(j.on_failure, OnFailure::Stop);
    assert_eq!(j.copies, Copies::default());
    assert_eq!((j.max_in_flight, j.dedupe_window), (16, 65_536));
    assert_eq!(
        j.retry,
        Retry {
            initial: Duration::from_millis(100),
            max: Duration::from_secs(10),
            max_attempts: 20
        }
    );
    assert!(j.rate_per_second.is_none() && j.report.is_none());
    assert!(j.target.headers.is_empty() && j.target.secret_headers.is_empty());
    let Selector::Logical { tenant, namespaces } = &j.source else {
        panic!("{:?}", j.source)
    };
    assert_eq!(tenant.as_str(), "acme");
    assert_eq!(namespaces.len(), 1);
}

#[test]
fn every_field_parses() {
    let v = json!({
        "job": "j.1_x",
        "brokers": "rp:9092",
        "topic": "t",
        "kafka": {"security.protocol": "SASL_SSL", "sasl.password": "pw-7781"},
        "proxy": "http://127.0.0.1:10000/",
        "source": {"physical": {"t_acme__orders": "orders_copy", "t_acme__users": "users"}},
        "target": {
            "headers": {"X-Tenant": "globex"},
            "secret_headers": {"authorization": "/run/secrets/token"}
        },
        "start": {"timestamp": "2026-11-24T10:00:00.000Z"},
        "stop": "follow",
        "copies": {"enabled": true, "sources": {"t_acme__base": "base"}},
        "on_failure": "skip",
        "rate_per_second": 50.5,
        "max_in_flight": 4,
        "retry": {"initial_ms": 5, "max_ms": 5, "max_attempts": 1},
        "dedupe_window": 10,
        "report": "/var/log/report.jsonl"
    });
    let j = parse(&v).unwrap();
    assert_eq!(j.proxy, "127.0.0.1:10000");
    assert_eq!(j.stop, Stop::Follow);
    assert_eq!(j.on_failure, OnFailure::Skip);
    assert!(matches!(j.start, Start::Timestamp(_)));
    assert!(j.copies.enabled && j.copies.sources.len() == 1);
    assert_eq!(j.rate_per_second, Some(50.5));
    assert_eq!(
        j.target.headers,
        [("x-tenant".to_owned(), "globex".to_owned())]
    );
    let (name, value) = &j.target.secret_headers[0];
    assert_eq!(name, "authorization");
    assert!(is(value, "Bearer client-token-91c2"), "newline trimmed");
    assert_eq!(
        j.report.as_deref(),
        Some(Path::new("/var/log/report.jsonl"))
    );
    assert!(matches!(j.source, Selector::Physical { ref namespaces } if namespaces.len() == 2));
}

/// P10-AC6: what the job prints holds neither a secret header's value nor
/// a Kafka setting's.
#[test]
fn p10_ac6_debug_of_a_job_shows_no_secret_value() {
    let v = with(
        with(
            minimal(),
            &["target"],
            json!({"secret_headers": {"authorization": "/run/secrets/token"}}),
        ),
        &["kafka"],
        json!({"sasl.password": "pw-7781"}),
    );
    let text = format!("{:?}", parse(&v).unwrap());
    assert!(
        text.contains("authorization") && text.contains("sasl.password"),
        "{text}"
    );
    assert!(!text.contains("client-token-91c2"), "{text}");
    assert!(!text.contains("pw-7781"), "{text}");
}

#[test]
fn start_positions_parse() {
    let j = parse(&with(
        minimal(),
        &["start"],
        json!({"offsets": {"0": 5, "2": 0}}),
    ))
    .unwrap();
    assert_eq!(j.start, Start::Offsets(BTreeMap::from([(0, 5), (2, 0)])));
    let j = parse(&with(
        minimal(),
        &["start"],
        json!({"offsets_file": "/tmp/offsets.json"}),
    ))
    .unwrap();
    assert_eq!(j.start, Start::Offsets(BTreeMap::from([(0, 120), (3, 7)])));
    let t = parse(&with(
        minimal(),
        &["start"],
        json!({"timestamp": "2026-11-24T10:00:00.250Z"}),
    ))
    .unwrap();
    assert_eq!(
        t.start,
        Start::Timestamp(parse_rfc3339_millis("2026-11-24T10:00:00.250Z").unwrap())
    );
}

#[test]
// A table of cases: one line each, long by design.
#[allow(clippy::too_many_lines)]
fn bad_fields_are_refused_by_name() {
    let cases: Vec<(Value, &str)> = vec![
        (with(minimal(), &["job"], json!("")), "job"),
        (with(minimal(), &["job"], json!("a b")), "job"),
        (with(minimal(), &["proxy"], json!("https://x:1")), "proxy"),
        (with(minimal(), &["proxy"], json!("http://x")), "proxy"),
        (with(minimal(), &["proxy"], json!("http://:1")), "proxy"),
        (with(minimal(), &["proxy"], json!("http://x/y:1")), "proxy"),
        (with(minimal(), &["stop"], json!("later")), "stop"),
        (with(minimal(), &["start"], json!("latest")), "start"),
        (
            with(minimal(), &["start"], json!({"timestamp": "yesterday"})),
            "start.timestamp",
        ),
        (
            with(minimal(), &["start"], json!({"offsets": {"x": 1}})),
            "start.offsets",
        ),
        (
            with(minimal(), &["start"], json!({"offsets": {"-1": 1}})),
            "start.offsets",
        ),
        (
            with(minimal(), &["start"], json!({"offsets": {"0": -1}})),
            "start.offsets",
        ),
        (
            with(minimal(), &["start"], json!({"offsets_file": "/nope"})),
            "/nope",
        ),
        (
            with(minimal(), &["rate_per_second"], json!(0)),
            "rate_per_second",
        ),
        (
            with(minimal(), &["rate_per_second"], json!(-1.0)),
            "rate_per_second",
        ),
        (
            with(minimal(), &["max_in_flight"], json!(0)),
            "max_in_flight",
        ),
        (
            with(minimal(), &["max_in_flight"], json!(1025)),
            "max_in_flight",
        ),
        (
            with(minimal(), &["retry"], json!({"max_attempts": 0})),
            "retry",
        ),
        (
            with(minimal(), &["retry"], json!({"initial_ms": 0})),
            "retry",
        ),
        (
            with(minimal(), &["retry"], json!({"initial_ms": 9, "max_ms": 8})),
            "retry",
        ),
        (
            with(minimal(), &["dedupe_window"], json!(0)),
            "dedupe_window",
        ),
        (with(minimal(), &["topic"], json!("")), "brokers"),
        (
            with(minimal(), &["source"], json!({"tenant": "acme"})),
            "source",
        ),
        (
            with(
                minimal(),
                &["source"],
                json!({"physical": {}, "tenant": "a", "namespaces": {}}),
            ),
            "source",
        ),
        (
            with(minimal(), &["source", "tenant"], json!("")),
            "source.tenant",
        ),
        (
            with(minimal(), &["source", "namespaces"], json!({})),
            "names no namespace",
        ),
        (
            with(minimal(), &["source", "namespaces"], json!({"a b": "x"})),
            "source.namespaces",
        ),
        (
            with(
                minimal(),
                &["source", "namespaces"],
                json!({"a": "x", "b": "x"}),
            ),
            "named twice",
        ),
        (
            with(minimal(), &["source"], json!({"physical": {"!": "x"}})),
            "source.physical",
        ),
        (
            with(
                minimal(),
                &["source"],
                json!({"physical": {"t_a__b": "a b"}}),
            ),
            "source.physical",
        ),
        (
            with(
                minimal(),
                &["target"],
                json!({"headers": {"x-tpx-tenant": "a"}}),
            ),
            "set by the replayer",
        ),
        (
            with(minimal(), &["target"], json!({"headers": {"Host": "a"}})),
            "set by the replayer",
        ),
        (
            with(
                minimal(),
                &["target"],
                json!({"headers": {"Authorization": "Bearer t"}}),
            ),
            "put it in target.secret_headers",
        ),
        (
            with(minimal(), &["target"], json!({"headers": {"a b": "a"}})),
            "not a header name",
        ),
        (
            with(minimal(), &["target"], json!({"headers": {"x": "a\nb"}})),
            "control byte",
        ),
        (
            with(
                minimal(),
                &["target"],
                json!({"secret_headers": {"x": "/nope"}}),
            ),
            "/nope",
        ),
        (
            with(
                minimal(),
                &["target"],
                json!({"headers": {"x": "1"}, "secret_headers": {"X": "/run/secrets/token"}}),
            ),
            "named twice",
        ),
        (
            with(minimal(), &["copies"], json!({"sources": {"t_a__b": "b"}})),
            "copies.enabled",
        ),
        (
            with(
                minimal(),
                &["copies"],
                json!({"enabled": true, "sources": {"t_a__b": "b c"}}),
            ),
            "copies.sources",
        ),
        (with(minimal(), &["extra"], json!(1)), "unknown field"),
        (json!([]), "config"),
    ];
    for (v, field) in cases {
        let e = refused(&v);
        assert!(e.contains(field), "{v} gave {e}");
    }
}

#[test]
fn a_secret_file_that_is_not_utf8_or_holds_a_control_byte_is_refused() {
    let mut f = files();
    f.0.insert(PathBuf::from("/bin"), vec![0xff, 0xfe]);
    f.0.insert(PathBuf::from("/ctl"), b"a\x01b".to_vec());
    for (p, why) in [("/bin", "not UTF-8"), ("/ctl", "control byte")] {
        let v = with(
            minimal(),
            &["target"],
            json!({"secret_headers": {"authorization": p}}),
        );
        let e = Job::parse_with(&v.to_string(), &f).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert!(!e.contains("a\u{1}b"), "{e}");
    }
}

#[test]
fn load_reads_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    std::fs::write(&token, "Bearer t").unwrap();
    let v = with(
        minimal(),
        &["target"],
        json!({"secret_headers": {"authorization": token}}),
    );
    let path = dir.path().join("job.json");
    std::fs::write(&path, v.to_string()).unwrap();
    let j = Job::load(&path).unwrap();
    assert!(is(&j.target.secret_headers[0].1, "Bearer t"));
    let e = Job::load(&dir.path().join("missing.json")).unwrap_err();
    assert!(matches!(e, ConfigError::File { .. }), "{e}");
}
#[path = "guide_tests.rs"]
mod guide;
