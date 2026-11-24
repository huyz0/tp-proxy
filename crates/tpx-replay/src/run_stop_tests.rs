//! How the runner stops: what a signal finishes, and a commit that fails.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Notify;

use super::run;
use super::tests::{Fake, ORDERS, USERS, go, job, no_claims, rec};
use crate::outcome::{Outcome, Stopped};
use crate::send::{Reply, Request, Transport, TransportError};
use crate::source::MemorySource;

/// Holds `orders` id 0 until `release`, and answers the rest at once,
/// noting each id it applied and waking `applied` for `users`.
struct Held {
    release: Arc<Notify>,
    users_done: Arc<Notify>,
    seen: std::sync::Mutex<Vec<(String, u64)>>,
}

impl Transport for Held {
    async fn send(&self, req: &Request) -> Result<Reply, TransportError> {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let id = body["upsert_rows"][0]["id"].as_u64().unwrap();
        if req.path == ORDERS && id == 0 {
            self.release.notified().await;
        }
        self.seen.lock().unwrap().push((req.path.clone(), id));
        if req.path == USERS {
            self.users_done.notify_one();
        }
        Ok(Reply {
            status: 200,
            retry_after: None,
            body: bytes::Bytes::new(),
        })
    }
}

/// One partition: `orders` 0 is slow, `orders` 1 waits behind it, `users`
/// 2 is applied. A signal then must still apply `orders` 1, so the commit
/// passes `users` 2 and a restart sends nothing again.
#[tokio::test]
async fn a_signal_finishes_the_queued_records_below_what_another_lane_applied() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    src.push(rec("orders", 1));
    src.push(rec("users", 2));
    src.push(rec("users", 3));
    let t = Held {
        release: Arc::new(Notify::new()),
        users_done: Arc::new(Notify::new()),
        seen: std::sync::Mutex::new(Vec::new()),
    };
    let j = job(&serde_json::json!({"max_in_flight": 2}));
    let (users_done, release) = (Arc::clone(&t.users_done), Arc::clone(&t.release));
    let stop = async move {
        users_done.notified().await;
        release.notify_one();
    };
    let mut out: Vec<Outcome> = Vec::new();
    let s = run(&j, &mut src, &t, &no_claims(), &mut out, stop).await;
    assert_eq!(s.stopped, Stopped::Signal);
    let seen = t.seen.lock().unwrap().clone();
    assert!(seen.contains(&(ORDERS.into(), 1)), "{seen:?}");
    let applied_users = seen.iter().filter(|(p, _)| p == USERS).count();
    let want = 2 + applied_users;
    assert_eq!(
        src.committed,
        BTreeMap::from([(0, i64::try_from(want).unwrap())])
    );
    assert_eq!(usize::try_from(s.applied).unwrap(), seen.len());

    src.restart();
    let again = Fake::default();
    go(&j, &mut src, &again).await;
    let resent: Vec<u64> = again
        .ids(USERS)
        .into_iter()
        .chain(again.ids(ORDERS))
        .collect();
    assert!(
        resent
            .iter()
            .all(|id| *id >= 2 && !seen.iter().any(|(_, s)| s == id)),
        "{resent:?}"
    );
}

/// A final commit that fails is a failed run: the next one would repeat
/// this one's work.
#[tokio::test]
async fn a_failed_final_commit_fails_the_run() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    src.fail_commits = true;
    let (s, _) = go(&job(&serde_json::json!({})), &mut src, &Fake::default()).await;
    assert_eq!(s.applied, 1);
    assert_eq!(s.stopped, Stopped::Failure);
    assert_eq!(s.error.as_deref(), Some("commit: kafka: commit refused"));
}
