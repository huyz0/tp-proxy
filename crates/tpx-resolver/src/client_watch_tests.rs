//! The invalidation watch (P17, H6 of the review).

use super::*;

fn invalidation(tenant: &str, ns: &str) -> proto::Invalidation {
    proto::Invalidation {
        tenant_id: tenant.to_owned(),
        logical_namespace: ns.to_owned(),
    }
}

/// P17-AC1: each pushed invalidation reaches the callback, a whole-tenant
/// one as `None` and an invalid one not at all; a stream that ends is
/// asked for again.
#[tokio::test(start_paused = true)]
async fn p17_ac1_pushed_invalidations_reach_the_callback_and_the_watch_reconnects() {
    let pushes = vec![
        invalidation("acme", "orders"),
        invalidation("", "orders"),
        invalidation("acme", ""),
    ];
    let (c, _) = client_pushing(Act::Answer, Some(pushes));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = c.watch_invalidations(move |t, ns| {
        tx.send((t.as_str().to_owned(), ns.map(|n| n.as_str().to_owned())))
            .unwrap();
    });
    let mut got = Vec::new();
    for _ in 0..4 {
        got.push(rx.recv().await.unwrap());
    }
    let one = ("acme".to_owned(), Some("orders".to_owned()));
    let all = ("acme".to_owned(), None);
    assert_eq!(got, [one.clone(), all.clone(), one, all]);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_resolver_without_the_watch_ends_it() {
    let (c, _) = client(Act::Answer);
    let end = c.watch_invalidations(|_, _| panic!("nothing is pushed"));
    assert_eq!(end.await.unwrap(), WatchEnd::Unimplemented);
}

/// A resolver that is down does not end the watch: it keeps asking, so
/// it follows the resolver once it is up.
#[tokio::test(start_paused = true)]
async fn the_watch_outlives_a_resolver_that_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = ResolverConfig::new(dir.path().join("absent.sock"));
    let c = GrpcResolver::start(cfg, Arc::new(FakeClock::new())).unwrap();
    let task = c.watch_invalidations(|_, _| {});
    tokio::time::sleep(WATCH_RETRY_MAX * 3).await;
    assert!(!task.is_finished());
    task.abort();
}
