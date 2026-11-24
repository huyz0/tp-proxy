//! The report: one JSON object per line for each selected record, then
//! the run summary. Built from typed fields only, so no header value and
//! no body can reach it.

use std::io::Write;

use serde_json::{Map, Value, json};

use crate::outcome::{Failure, Outcome, Summary, Verdict};
use crate::run::Sink;

/// The line for one outcome.
#[must_use]
pub fn line(o: &Outcome) -> Value {
    let mut m = Map::new();
    m.insert("partition".into(), o.partition.into());
    m.insert("offset".into(), o.offset.into());
    let mut put = |k: &str, v: Option<&str>| {
        if let Some(v) = v {
            m.insert(k.into(), v.into());
        }
    };
    put("request_id", o.request_id.as_deref());
    put("route", o.route.map(tpx_core::Route::as_str));
    put("source", o.source.as_deref());
    put("target", o.target.as_deref());
    match &o.verdict {
        Verdict::Applied {
            status,
            attempts,
            conditional,
            rows,
        } => {
            m.insert("outcome".into(), "applied".into());
            m.insert("status".into(), (*status).into());
            m.insert("attempts".into(), (*attempts).into());
            if !conditional.is_empty() {
                m.insert("conditional".into(), json!(conditional));
                m.insert("rows".into(), json!(rows));
            }
        }
        Verdict::Skipped(s) => {
            m.insert("outcome".into(), "skipped".into());
            m.insert("reason".into(), s.as_str().into());
        }
        Verdict::Failed(f) => {
            m.insert("outcome".into(), "failed".into());
            m.insert("reason".into(), f.as_str().into());
            match f {
                Failure::Rejected { status, error } => {
                    m.insert("status".into(), (*status).into());
                    m.insert("error".into(), error.as_str().into());
                }
                Failure::RetriesExhausted { status: Some(s) } => {
                    m.insert("status".into(), (*s).into());
                }
                _ => {}
            }
        }
    }
    Value::Object(m)
}

/// The summary line.
#[must_use]
pub fn summary(s: &Summary) -> Value {
    let mut inner = json!({
        "applied": s.applied,
        "skipped": s.skipped,
        "failed": s.failed,
        "ignored": s.ignored,
        "conditional": s.conditional,
        "lag": s.lag,
        "stopped": s.stopped.as_str(),
    });
    if s.abandoned > 0 {
        inner["abandoned"] = s.abandoned.into();
    }
    if let Some(e) = &s.error {
        inner["error"] = e.as_str().into();
    }
    json!({ "summary": inner })
}

/// Writes JSON Lines to `W`, flushing each line so a reader following the
/// file sees it at once. A write that fails is counted, not fatal: the
/// checkpoint, not the report, is what a restart relies on.
#[derive(Debug)]
pub struct JsonLines<W: Write> {
    out: W,
    /// Lines that could not be written.
    pub lost: u64,
}

impl<W: Write> JsonLines<W> {
    /// A report into `out`.
    pub const fn new(out: W) -> Self {
        Self { out, lost: 0 }
    }

    /// Write one line.
    pub fn write(&mut self, v: &Value) {
        let ok = serde_json::to_writer(&mut self.out, v).is_ok()
            && self.out.write_all(b"\n").is_ok()
            && self.out.flush().is_ok();
        if !ok {
            self.lost += 1;
        }
    }

    /// The writer back.
    pub fn into_inner(self) -> W {
        self.out
    }
}

impl<W: Write> Sink for JsonLines<W> {
    fn outcome(&mut self, o: &Outcome) {
        self.write(&line(o));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tpx_core::Route;

    use super::*;
    use crate::outcome::{Skip, Stopped};

    fn o(verdict: Verdict) -> Outcome {
        Outcome {
            partition: 0,
            offset: 41,
            request_id: Some("9f0c".into()),
            route: Some(Route::Write),
            source: Some("t_acme__orders".into()),
            target: Some("orders_copy".into()),
            verdict,
        }
    }

    #[test]
    fn each_verdict_has_its_line() {
        let applied = line(&o(Verdict::Applied {
            status: 200,
            attempts: 1,
            conditional: vec![],
            rows: BTreeMap::new(),
        }));
        assert_eq!(
            applied,
            json!({"partition":0,"offset":41,"request_id":"9f0c","route":"write","source":"t_acme__orders","target":"orders_copy","outcome":"applied","status":200,"attempts":1})
        );
        let cond = line(&o(Verdict::Applied {
            status: 200,
            attempts: 3,
            conditional: vec!["upsert_condition"],
            rows: BTreeMap::from([("rows_affected".into(), 0)]),
        }));
        assert_eq!(cond["conditional"], json!(["upsert_condition"]));
        assert_eq!(cond["rows"], json!({"rows_affected": 0}));
        let skip = line(&o(Verdict::Skipped(Skip::Duplicate)));
        assert_eq!(
            (skip["outcome"].as_str(), skip["reason"].as_str()),
            (Some("skipped"), Some("duplicate"))
        );
        let rejected = line(&o(Verdict::Failed(Failure::Rejected {
            status: 400,
            error: "bad".into(),
        })));
        assert_eq!(
            (
                rejected["reason"].as_str(),
                rejected["status"].as_u64(),
                rejected["error"].as_str()
            ),
            (Some("rejected"), Some(400), Some("bad"))
        );
        let ex = line(&o(Verdict::Failed(Failure::RetriesExhausted {
            status: Some(503),
        })));
        assert_eq!(ex["status"], 503);
        let ex = line(&o(Verdict::Failed(Failure::RetriesExhausted {
            status: None,
        })));
        assert!(ex.get("status").is_none());
        let mut bare = o(Verdict::Failed(Failure::Undecodable));
        bare.request_id = None;
        bare.route = None;
        bare.source = None;
        bare.target = None;
        assert_eq!(
            line(&bare),
            json!({"partition":0,"offset":41,"outcome":"failed","reason":"undecodable"})
        );
    }

    #[test]
    fn the_summary_line_names_every_total() {
        let mut s = Summary::new();
        s.applied = 500;
        s.ignored = 12;
        assert_eq!(
            summary(&s),
            json!({"summary":{"applied":500,"skipped":0,"failed":0,"ignored":12,"conditional":0,"lag":0,"stopped":"end"}})
        );
        s.stopped = Stopped::Failure;
        s.error = Some("kafka: down".into());
        assert_eq!(summary(&s)["summary"]["error"], "kafka: down");
        assert_eq!(summary(&s)["summary"]["stopped"], "failure");
        assert_eq!(Stopped::Signal.as_str(), "signal");
        assert!(summary(&s)["summary"].get("abandoned").is_none());
        s.abandoned = 2;
        assert_eq!(summary(&s)["summary"]["abandoned"], 2);
    }

    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_are_written_one_per_outcome_and_a_failed_write_is_counted() {
        let mut r = JsonLines::new(Vec::new());
        r.outcome(&o(Verdict::Skipped(Skip::DependsOnSource)));
        r.write(&summary(&Summary::new()));
        let text = String::from_utf8(r.into_inner()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("depends_on_source") && lines[1].starts_with("{\"summary\""));
        let mut b = JsonLines::new(Broken);
        b.write(&json!({}));
        assert_eq!(b.lost, 1);
    }
}
