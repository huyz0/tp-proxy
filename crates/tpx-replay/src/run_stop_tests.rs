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

/// Never answers: a retry loop against a proxy that stays away.
struct Away;

impl Transport for Away {
    async fn send(&self, _req: &Request) -> Result<Reply, TransportError> {
        std::future::pending().await
    }
}

/// A signal waits at most `STOP_GRACE` for what is in flight, then gives
/// up on it: the record stays uncommitted, so a restart sends it again.
#[tokio::test(start_paused = true)]
async fn a_signal_abandons_what_is_still_in_flight_after_the_grace() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    let j = job(&serde_json::json!({}));
    let stop = tokio::time::sleep(std::time::Duration::from_millis(10));
    let mut out: Vec<Outcome> = Vec::new();
    // With time paused, a witness that wakes just before the grace ends
    // shows the run waited for it, and the timeout that it did not wait
    // much longer.
    let waited = tokio::spawn(tokio::time::sleep(
        super::STOP_GRACE
            .checked_sub(std::time::Duration::from_millis(1))
            .unwrap(),
    ));
    let s = tokio::time::timeout(
        super::STOP_GRACE * 2,
        run(&j, &mut src, &Away, &no_claims(), &mut out, stop),
    )
    .await
    .expect("the grace ended the run");
    assert!(waited.is_finished(), "the run did not wait for the grace");
    assert_eq!(s.stopped, Stopped::Signal);
    assert_eq!(s.abandoned, 1);
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(src.committed.get(&0).copied().unwrap_or(0), 0);
}

/// Periodic commits do not wait for the broker; the last one does.
#[tokio::test]
async fn only_the_final_commit_waits_for_the_broker() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    let (s, _) = go(&job(&serde_json::json!({})), &mut src, &Fake::default()).await;
    assert_eq!(s.applied, 1);
    let waits = &src.commit_waits;
    assert_eq!(waits.last(), Some(&crate::source::Wait::Sync), "{waits:?}");
    assert!(
        waits[..waits.len() - 1]
            .iter()
            .all(|w| *w == crate::source::Wait::Background),
        "{waits:?}"
    );
}
