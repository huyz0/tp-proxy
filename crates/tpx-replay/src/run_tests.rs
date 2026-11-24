use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use object_store::memory::InMemory;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::*;
use crate::claim::StoreClaims;
use crate::config::Job;
use crate::http::HttpTransport;
use crate::http::tests::{answer, serve};
use crate::record::tests::{meta, polled};
use crate::send::{Reply, Request, TransportError};
use crate::source::MemorySource;

pub(crate) fn job(extra: &Value) -> Job {
    let mut v = json!({
        "job": "t",
        "proxy": "http://127.0.0.1:1",
        "source": {"tenant": "acme", "namespaces": {"orders": "orders_copy", "users": "users_copy"}},
        "retry": {"initial_ms": 1, "max_ms": 2, "max_attempts": 3},
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    Job::parse_with(&v.to_string(), &crate::config::Disk).unwrap()
}

/// A record of `acme/<ns>` with id `id` and request id `rid-<id>`.
pub(crate) fn rec(ns: &str, id: u64) -> Polled {
    let mut m = meta("acme", ns);
    m.request_id = format!("rid-{ns}-{id}");
    polled(
        m,
        json!({"upsert_rows": [{"id": id}]}).to_string().as_bytes(),
    )
}

/// Answers every request with `status` (or what `f` says) and notes it.
#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) seen: Mutex<Vec<(String, Value)>>,
    pub(crate) status: Mutex<BTreeMap<String, u16>>,
    pub(crate) reply_body: Mutex<Option<String>>,
    pub(crate) after: Mutex<Option<(usize, Arc<Notify>)>>,
}

impl Fake {
    pub(crate) fn ids(&self, path: &str) -> Vec<u64> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, b)| b["upsert_rows"][0]["id"].as_u64().unwrap())
            .collect()
    }
}

impl Transport for Fake {
    async fn send(&self, req: &Request) -> Result<Reply, TransportError> {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let n = {
            let mut s = self.seen.lock().unwrap();
            s.push((req.path.clone(), body));
            s.len()
        };
        if let Some((at, notify)) = &*self.after.lock().unwrap()
            && n == *at
        {
            notify.notify_one();
        }
        tokio::task::yield_now().await;
        let status = self
            .status
            .lock()
            .unwrap()
            .get(&req.path)
            .copied()
            .unwrap_or(200);
        Ok(Reply {
            status,
            retry_after: None,
            body: self
                .reply_body
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default()
                .into(),
        })
    }
}

pub(crate) fn no_claims() -> StoreClaims {
    StoreClaims::new(Arc::new(InMemory::new()), "s3://none/")
}

pub(crate) async fn go(j: &Job, src: &mut MemorySource, t: &Fake) -> (Summary, Vec<Outcome>) {
    let mut out = Vec::new();
    let s = run(j, src, t, &no_claims(), &mut out, std::future::pending()).await;
    (s, out)
}

pub(crate) const ORDERS: &str = "/v2/namespaces/orders_copy";
pub(crate) const USERS: &str = "/v2/namespaces/users_copy";

#[tokio::test]
async fn selected_records_are_applied_in_order_per_namespace() {
    let mut src = MemorySource::default();
    for id in 0..50 {
        src.push(rec(if id % 3 == 0 { "users" } else { "orders" }, id));
        let mut other = meta("globex", "orders");
        other.request_id = format!("g{id}");
        src.push(polled(other, b"{}"));
    }
    let t = Fake::default();
    let (s, out) = go(&job(&json!({"max_in_flight": 2})), &mut src, &t).await;
    let want = |m: u64| -> Vec<u64> { (0..50).filter(|i| (i % 3 == 0) == (m == 0)).collect() };
    assert_eq!(t.ids(USERS), want(0));
    assert_eq!(t.ids(ORDERS), want(1));
    assert_eq!(
        (s.applied, s.ignored, s.failed, s.skipped, s.lag),
        (50, 50, 0, 0, 0)
    );
    assert_eq!(s.stopped, Stopped::End);
    assert_eq!(out.len(), 50);
    assert_eq!(src.committed, BTreeMap::from([(0, 100)]));
    assert!(out.iter().all(|o| matches!(
        o.verdict,
        Verdict::Applied {
            status: 200,
            attempts: 1,
            ..
        }
    )));
    let o = out.iter().find(|o| o.offset == 0).unwrap();
    assert_eq!(o.target.as_deref(), Some("users_copy"));
    assert_eq!(o.source.as_deref(), Some("t_acme__users"));
}

/// P10-AC3: a replay that stopped after 200 records resumes at the 201st
/// and applies nothing twice.
#[tokio::test]
async fn p10_ac3_a_stopped_replay_resumes_at_the_next_record() {
    let mut src = MemorySource::default();
    for id in 0..200 {
        src.push(rec("orders", id));
    }
    let t = Fake::default();
    let j = job(&json!({}));
    let (first, _) = go(&j, &mut src, &t).await;
    assert_eq!((first.applied, first.stopped), (200, Stopped::End));
    assert_eq!(src.committed[&0], 200);
    for id in 200..500 {
        src.push(rec("orders", id));
    }
    src.restart();
    let (second, out) = go(&j, &mut src, &t).await;
    assert_eq!(second.applied, 300);
    assert_eq!(out[0].offset, 200, "it resumes at record 201");
    assert_eq!(
        t.ids(ORDERS),
        (0..500).collect::<Vec<_>>(),
        "each once, in order"
    );
}

#[tokio::test]
async fn a_signal_lets_in_flight_writes_finish_and_a_restart_applies_nothing_twice() {
    let mut src = MemorySource::default();
    for id in 0..300 {
        src.push(rec(if id % 2 == 0 { "orders" } else { "users" }, id));
    }
    let t = Fake::default();
    let stop = Arc::new(Notify::new());
    *t.after.lock().unwrap() = Some((120, Arc::clone(&stop)));
    let j = job(&json!({}));
    let mut out = Vec::new();
    let s = run(&j, &mut src, &t, &no_claims(), &mut out, stop.notified()).await;
    assert_eq!(s.stopped, Stopped::Signal);
    let sent = t.seen.lock().unwrap().len();
    assert!((120..300).contains(&sent), "{sent}");
    assert_eq!(
        usize::try_from(s.applied).unwrap(),
        sent,
        "what was in flight finished"
    );
    assert!(s.lag > 0);
    src.restart();
    *t.after.lock().unwrap() = None;
    go(&j, &mut src, &t).await;
    let mut all: Vec<u64> = t.ids(ORDERS).into_iter().chain(t.ids(USERS)).collect();
    all.sort_unstable();
    assert_eq!(
        all,
        (0..300).collect::<Vec<_>>(),
        "nothing twice, nothing lost"
    );
}

/// P10-AC5: a 429 from upstream is retried with backoff, and the
/// namespace's next record waits for it.
#[tokio::test]
async fn p10_ac5_a_429_is_retried_with_backoff_and_keeps_order() {
    let (addr, seen) = serve(vec![
        answer(429, "", r#"{"status":"error","error":"slow down"}"#),
        answer(429, "retry-after: 0\r\n", ""),
        answer(200, "", "{}"),
    ])
    .await;
    let j = job(
        &json!({"proxy": format!("http://{addr}"), "retry": {"initial_ms": 20, "max_ms": 40, "max_attempts": 5}}),
    );
    let t = HttpTransport::new(&j.proxy, &j.target).unwrap();
    let mut src = MemorySource::default();
    for id in 1..=3 {
        src.push(rec("orders", id));
    }
    let mut out = Vec::new();
    let s = run(
        &j,
        &mut src,
        &t,
        &no_claims(),
        &mut out,
        std::future::pending(),
    )
    .await;
    assert_eq!((s.applied, s.failed), (3, 0));
    let ids: Vec<u64> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::from_slice::<Value>(&r.body).unwrap()["upsert_rows"][0]["id"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(ids, [1, 1, 1, 2, 3], "record 1 is retried before 2 is sent");
    assert!(matches!(
        out[0].verdict,
        Verdict::Applied { attempts: 3, .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn the_rate_limit_spaces_record_starts() {
    let mut src = MemorySource::default();
    for id in 0..10 {
        src.push(rec(if id % 2 == 0 { "orders" } else { "users" }, id));
    }
    let t = Fake::default();
    #[allow(clippy::disallowed_methods)] // paused test time, not the real clock
    let began = tokio::time::Instant::now();
    let (s, _) = go(&job(&json!({"rate_per_second": 5.0})), &mut src, &t).await;
    assert_eq!(s.applied, 10);
    let took = began.elapsed();
    assert!(
        took >= Duration::from_millis(1800) && took < Duration::from_secs(3),
        "{took:?}"
    );
}
