use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tpx_core::SecretString;

use super::*;

/// What the server saw of one request.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub head: String,
    pub body: Vec<u8>,
}

/// A loopback HTTP/1.1 server answering from `answers` in turn (the last
/// repeats), keeping each connection open.
pub(crate) async fn serve(answers: Vec<String>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let answers = Arc::new(answers);
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let log = Arc::clone(&log);
            let answers = Arc::clone(&answers);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                loop {
                    let Some(end) = find(&buf, b"\r\n\r\n") else {
                        let mut chunk = [0u8; 4096];
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    while buf.len() < end + 4 + len {
                        let mut chunk = [0u8; 4096];
                        let n = s.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body = buf[end + 4..end + 4 + len].to_vec();
                    buf.drain(..end + 4 + len);
                    let n = {
                        let mut g = log.lock().unwrap();
                        g.push(Seen { head, body });
                        g.len()
                    };
                    let a = &answers[(n - 1).min(answers.len() - 1)];
                    if s.write_all(a.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, seen)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

pub(crate) fn answer(status: u16, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\n{extra}\r\n{body}",
        body.len()
    )
}

fn target() -> Target {
    Target {
        headers: vec![("x-tenant".into(), "globex".into())],
        secret_headers: vec![(
            "authorization".into(),
            SecretString::new("Bearer client-token-91c2".into()),
        )],
    }
}

fn req(body: &'static [u8]) -> Request {
    Request {
        method: "POST",
        path: "/v2/namespaces/orders_copy".into(),
        content_type: Some("application/json".into()),
        body: Bytes::from_static(body),
    }
}

#[tokio::test]
async fn a_request_carries_the_target_identity_and_the_body() {
    let (addr, seen) = serve(vec![answer(200, "", r#"{"rows_affected":1}"#)]).await;
    let t = HttpTransport::new(&addr, &target()).unwrap();
    let r = t.send(&req(b"{\"upsert_rows\":[]}")).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.body, r#"{"rows_affected":1}"#);
    let s = seen.lock().unwrap()[0].clone();
    let head = s.head.to_ascii_lowercase();
    assert!(
        head.starts_with("post /v2/namespaces/orders_copy http/1.1"),
        "{head}"
    );
    for h in [
        "x-tenant: globex",
        "authorization: bearer client-token-91c2",
        "content-type: application/json",
        &format!("host: {addr}"),
    ] {
        assert!(head.contains(h), "{h} in {head}");
    }
    assert_eq!(s.body, b"{\"upsert_rows\":[]}");
    let text = format!("{t:?}");
    assert!(
        text.contains("authorization") && !text.contains("client-token"),
        "{text}"
    );
}

#[tokio::test]
async fn retry_after_is_read_and_a_long_body_is_cut() {
    let long = "x".repeat(REPLY_CAP + 10);
    let (addr, _) = serve(vec![answer(429, "retry-after: 3\r\n", &long)]).await;
    let t = HttpTransport::new(&addr, &target()).unwrap();
    let r = t.send(&req(b"{}")).await.unwrap();
    assert_eq!(
        (r.status, r.retry_after),
        (429, Some(Duration::from_secs(3)))
    );
    assert_eq!(r.body.len(), REPLY_CAP);
}

#[tokio::test]
async fn a_refused_connection_is_a_transport_error() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    drop(l);
    let t = HttpTransport::new(&addr, &target()).unwrap();
    assert!(t.send(&req(b"{}")).await.is_err());
}

#[test]
fn a_header_http_cannot_carry_is_refused_by_name() {
    let mut bad = target();
    bad.secret_headers = vec![("authorization".into(), SecretString::new("a\u{7f}b".into()))];
    let e = HttpTransport::new("h:1", &bad).unwrap_err().to_string();
    assert!(
        e.contains("authorization") && !e.contains("a\u{7f}b"),
        "{e}"
    );
    let t = HttpTransport::new("h:1", &target()).unwrap();
    let mut r = req(b"{}");
    r.path = "no slash".into();
    assert!(t.request(&r).is_err());
}
