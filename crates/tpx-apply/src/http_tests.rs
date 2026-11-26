use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tpx_core::{Region, Route};
use tpx_mock_tpuf::{Config, Mock};
use tpx_testkit::FakeResolver;

use super::*;
use crate::testing::{KEY, RETRY, ROWS, no_claims, ns, record};
use crate::{Applier, CredentialFiles, HeaderIdentity, Options, Verdict};

/// P15-AC9: a record applied through the HTTP transport lands in the mock
/// on a loopback port, with the key from the file.
#[tokio::test]
async fn p15_ac9_http_transport_applies_to_the_mock_on_a_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock = Arc::new(Mock::new(Config::default()).unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(tpx_mock_tpuf::server::serve(
        listener,
        Arc::clone(&mock),
        async move {
            let _ = stopped.await;
        },
    ));
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("k");
    std::fs::write(&key, KEY).unwrap();
    let options = Options::new(
        BTreeMap::from([(Region::parse("local").unwrap(), format!("http://{addr}"))]),
        RETRY,
    );
    let applier = Applier::new(
        FakeResolver::new(),
        HttpTransport::new().unwrap(),
        Arc::new(HeaderIdentity::new().tenant_as("x-tenant")),
        Arc::new(CredentialFiles::new(BTreeMap::from([(
            "tpuf-local".to_owned(),
            key,
        )]))),
        no_claims(),
        options,
    );
    let rec = record("acme", "orders", Route::Write, "r1", ROWS);
    let v = applier.apply(&rec, &ns("orders")).await;
    assert!(matches!(v, Verdict::Applied { status: 200, .. }), "{v:?}");
    let got = mock.recorded();
    let w = got
        .iter()
        .find(|r| r.path == "/v2/namespaces/t_acme__orders")
        .unwrap();
    assert!(
        w.headers
            .iter()
            .any(|(n, v)| n == "authorization" && v.ends_with(KEY))
    );
    assert_eq!(w.body["upsert_rows"][1]["id"], 2);
    assert_eq!(
        w.body["encryption"]["key_name"],
        "arn:aws:kms:local:000000000000:key/acme"
    );
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

fn request(url: String) -> Request {
    Request {
        method: "POST",
        url,
        api_key: tpx_core::SecretString::new(KEY.to_owned()),
        content_type: None,
        body: Bytes::from_static(b"{}"),
    }
}

#[tokio::test]
async fn retry_after_is_read_the_body_capped_and_errors_name_no_key() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = s.read(&mut buf).await.unwrap();
        let body = "x".repeat(REPLY_CAP + 10);
        let head = format!(
            "HTTP/1.1 429 Too Many Requests\r\nretry-after: 7\r\ncontent-length: {}\r\n\r\n",
            body.len()
        );
        s.write_all(head.as_bytes()).await.unwrap();
        s.write_all(body.as_bytes()).await.unwrap();
    });
    let t = HttpTransport::new().unwrap();
    let r = t
        .send(&request(format!("http://{addr}/v2/namespaces/x")))
        .await
        .unwrap();
    assert_eq!(r.status, 429);
    assert_eq!(r.retry_after, Some(Duration::from_secs(7)));
    assert_eq!(r.body.len(), REPLY_CAP);

    // Nothing listens there any more.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gone = closed.local_addr().unwrap();
    drop(closed);
    let e = t
        .send(&request(format!("http://{gone}/v2/namespaces/x")))
        .await
        .unwrap_err();
    assert!(!e.to_string().contains(KEY), "{e}");
    let mut bad = request(format!("http://{gone}/x"));
    bad.method = "NOT A METHOD";
    assert_eq!(t.send(&bad).await.unwrap_err().0, "bad method");
    let mut key = request(format!("http://{gone}/x"));
    key.api_key = tpx_core::SecretString::new("bad\nkey".to_owned());
    let e = t.send(&key).await.unwrap_err();
    assert!(!e.0.contains("bad\nkey"), "{e}");
}
