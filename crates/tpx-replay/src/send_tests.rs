use std::sync::Mutex;

use super::*;

fn retry(max_attempts: u32) -> Retry {
    Retry {
        initial: Duration::from_millis(100),
        max: Duration::from_millis(350),
        max_attempts,
    }
}

/// Answers from a script and notes the (virtual) time of each send.
struct Script {
    replies: Mutex<Vec<Result<Reply, TransportError>>>,
    at: Mutex<Vec<Duration>>,
    origin: tokio::time::Instant,
}

impl Script {
    #[allow(clippy::disallowed_methods)] // paused test time, not the real clock
    fn new(mut replies: Vec<Result<Reply, TransportError>>) -> Self {
        replies.reverse();
        Self {
            replies: Mutex::new(replies),
            at: Mutex::new(Vec::new()),
            origin: tokio::time::Instant::now(),
        }
    }

    fn gaps(&self) -> Vec<Duration> {
        let at = self.at.lock().unwrap();
        at.windows(2).map(|w| w[1].saturating_sub(w[0])).collect()
    }
}

impl Transport for Script {
    #[allow(clippy::disallowed_methods)] // paused test time, not the real clock
    async fn send(&self, _: &Request) -> Result<Reply, TransportError> {
        self.at.lock().unwrap().push(self.origin.elapsed());
        self.replies
            .lock()
            .unwrap()
            .pop()
            .unwrap_or_else(|| Err(TransportError("script ran out".into())))
    }
}

#[allow(clippy::unnecessary_wraps)] // an element of a script of results
fn status(s: u16) -> Result<Reply, TransportError> {
    Ok(Reply {
        status: s,
        retry_after: None,
        body: Bytes::new(),
    })
}

fn req() -> Request {
    Request {
        method: "POST",
        path: "/v2/namespaces/a".into(),
        content_type: None,
        body: Bytes::from_static(b"{\"upsert_rows\":[]}"),
    }
}

/// P10-AC5: the backoff between retries of a 429, observed in paused time.
#[tokio::test(start_paused = true)]
async fn a_429_is_retried_with_doubling_backoff() {
    let t = Script::new(vec![
        status(429),
        status(503),
        Err(TransportError("reset".into())),
        status(429),
        status(200),
    ]);
    let sent = send_with_retry(&t, &req(), &retry(10)).await;
    let Sent::Answered { reply, attempts } = sent else {
        panic!("{sent:?}")
    };
    assert_eq!((reply.status, attempts), (200, 5));
    let ms: Vec<u128> = t.gaps().iter().map(Duration::as_millis).collect();
    assert_eq!(ms, [100, 200, 350, 350], "doubling, capped at max");
}

#[tokio::test(start_paused = true)]
async fn retry_after_is_honoured_when_longer() {
    let mut r = status(429).unwrap();
    r.retry_after = Some(Duration::from_secs(2));
    let t = Script::new(vec![Ok(r), status(200)]);
    send_with_retry(&t, &req(), &retry(3)).await;
    assert_eq!(t.gaps(), [Duration::from_secs(2)]);
}

#[tokio::test(start_paused = true)]
async fn attempts_run_out() {
    let t = Script::new(vec![status(429), status(429)]);
    assert_eq!(
        send_with_retry(&t, &req(), &retry(2)).await,
        Sent::Exhausted {
            status: Some(429),
            attempts: 2
        }
    );
    let t = Script::new(vec![]);
    assert_eq!(
        send_with_retry(&t, &req(), &retry(1)).await,
        Sent::Exhausted {
            status: None,
            attempts: 1
        }
    );
}

#[tokio::test(start_paused = true)]
async fn other_statuses_are_answers_not_retries() {
    for s in [200, 202, 400, 401, 403, 404, 409, 413, 500, 501] {
        let t = Script::new(vec![status(s)]);
        let Sent::Answered { reply, attempts } = send_with_retry(&t, &req(), &retry(5)).await
        else {
            panic!("{s}")
        };
        assert_eq!((reply.status, attempts), (s, 1));
    }
}

#[test]
fn backoff_caps_retry_after_and_never_overflows() {
    let r = retry(5);
    assert_eq!(backoff(&r, 1, None), Duration::from_millis(100));
    assert_eq!(backoff(&r, 64, None), Duration::from_millis(350));
    assert_eq!(
        backoff(&r, 1, Some(Duration::from_hours(24))),
        RETRY_AFTER_CAP
    );
    assert_eq!(
        backoff(&r, 3, Some(Duration::from_millis(1))),
        Duration::from_millis(350)
    );
}

#[test]
fn every_captured_route_has_a_request_and_tpx_route_classifies_it_back() {
    let target = LogicalNamespace::parse("orders_copy").unwrap();
    for route in Route::ALL {
        let made = route_request(route, &target);
        assert_eq!(made.is_some(), route.is_captured(), "{route}");
        if let Some((method, path)) = made {
            let c = tpx_route::classify(method, &path).unwrap();
            assert_eq!(c.route, route, "{method} {path}");
        }
    }
}

#[test]
fn debug_of_a_request_shows_no_body() {
    let text = format!("{:?}", req());
    assert!(
        text.contains("len: 18") && !text.contains("upsert_rows"),
        "{text}"
    );
}
