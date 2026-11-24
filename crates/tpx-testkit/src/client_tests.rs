use super::*;
use serde_json::json;
use std::sync::Mutex;

/// Records each request and answers with a fixed body, or refuses.
#[derive(Debug, Default)]
struct Script {
    seen: Mutex<Vec<Request>>,
    reply: Option<Value>,
    refuse: bool,
}

impl Transport for Script {
    fn call(&self, req: Request) -> Pending<'_> {
        self.seen.lock().unwrap().push(req);
        let body = self.reply.clone().unwrap_or(json!({}));
        let refuse = self.refuse;
        Box::pin(async move {
            if refuse {
                return Err("connection refused".to_owned());
            }
            Ok(Reply::from_parts(200, vec![], body.to_string().as_bytes()))
        })
    }
}

fn scripted(script: Script, key: Option<&str>) -> (Arc<Script>, TpufClient) {
    let s = Arc::new(script);
    (s.clone(), TpufClient::with_transport("http://t/", key, s))
}

#[tokio::test]
async fn each_helper_sends_its_route_with_the_key() {
    let (s, c) = scripted(Script::default(), Some("k"));
    let b = json!({"upsert_rows": []});
    c.write("ns", &b).await.unwrap();
    c.query("ns", &b).await.unwrap();
    c.metadata("ns").await.unwrap();
    c.delete_namespace("ns").await.unwrap();
    c.list(None).await.unwrap();
    c.list(Some("t_")).await.unwrap();
    c.send("patch", "/v1/namespaces/ns/metadata", Some(&b))
        .await
        .unwrap();
    let seen = s.seen.lock().unwrap();
    let routes: Vec<_> = seen
        .iter()
        .map(|r| format!("{} {}", r.method, r.url))
        .collect();
    assert_eq!(
        routes,
        [
            "POST http://t/v2/namespaces/ns",
            "POST http://t/v2/namespaces/ns/query",
            "GET http://t/v2/namespaces/ns/metadata",
            "DELETE http://t/v2/namespaces/ns",
            "GET http://t/v1/namespaces",
            "GET http://t/v1/namespaces?prefix=t_",
            "PATCH http://t/v1/namespaces/ns/metadata",
        ]
    );
    assert!(seen.iter().all(|r| r.bearer.as_deref() == Some("k")));
    assert_eq!(seen[0].body, Some(b));
    assert_eq!(seen[2].body, None);
}

#[tokio::test]
async fn mock_helpers_read_and_clear_the_recording() {
    let recording = Script {
        reply: Some(json!({"requests": [{"path": "/x"}]})),
        ..Script::default()
    };
    let (s, c) = scripted(recording, None);
    assert_eq!(c.mock_requests().await.unwrap(), [json!({"path": "/x"})]);
    c.mock_reset().await.unwrap();
    {
        let seen = s.seen.lock().unwrap();
        assert_eq!(seen[1].method, "DELETE");
        assert!(seen.iter().all(|r| r.bearer.is_none()));
    }
    let refusing = Script {
        refuse: true,
        ..Script::default()
    };
    let (_, c) = scripted(refusing, None);
    assert!(c.mock_requests().await.unwrap_err().contains("refused"));
    let (_, c) = scripted(Script::default(), None);
    assert!(c.mock_requests().await.unwrap().is_empty());
}

#[test]
fn replies_parse_json_text_and_empty_bodies() {
    let h = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    let r = Reply::from_parts(200, h, br#"{"status":"OK"}"#);
    assert_eq!(r.header("content-type"), Some("application/json"));
    assert_eq!(r.header("x-missing"), None);
    assert_eq!(r.clone().ok().unwrap(), json!({"status": "OK"}));
    assert_eq!(
        Reply::from_parts(502, vec![], b"bad gateway").body,
        json!("bad gateway")
    );
    assert_eq!(Reply::from_parts(204, vec![], b"").body, Value::Null);
    let err = Reply::from_parts(429, vec![], br#"{"error":"slow down"}"#)
        .ok()
        .unwrap_err();
    assert!(err.contains("429") && err.contains("slow down"), "{err}");
}

#[test]
fn http_clients_build_and_urls_join_without_doubled_slashes() {
    let c = TpufClient::new("http://127.0.0.1:1/", "k").unwrap();
    assert_eq!(c.url("/v1/namespaces"), "http://127.0.0.1:1/v1/namespaces");
    let c = TpufClient::without_key("http://h:2").unwrap();
    assert_eq!(c.url("/x"), "http://h:2/x");
}

/// Nothing listens on port 1, so the connection is refused at once: the HTTP
/// transport reports it as an error, not a reply, and no port is bound.
#[tokio::test]
async fn the_http_transport_reports_a_refused_connection_as_an_error() {
    let c = TpufClient::new("http://127.0.0.1:1", "k").unwrap();
    let err = c.write("ns", &json!({})).await.unwrap_err();
    assert!(err.contains("127.0.0.1:1"), "{err}");
    let bad = Request {
        method: "NOT A METHOD".into(),
        url: "http://127.0.0.1:1/".into(),
        bearer: None,
        body: None,
    };
    assert!(Http::new().unwrap().call(bad).await.is_err());
}

#[test]
fn list_prefixes_are_percent_encoded() {
    assert_eq!(query_value("t_a-b.c~"), "t_a-b.c~");
    assert_eq!(query_value("a&b=c #+/é"), "a%26b%3Dc%20%23%2B%2F%C3%A9");
}

#[test]
fn debug_output_never_prints_the_key() {
    let c = TpufClient::new("http://t", "tpuf_secret").unwrap();
    let r = Request {
        method: "GET".into(),
        url: "http://t/x".into(),
        bearer: Some("tpuf_secret".into()),
        body: None,
    };
    for shown in [format!("{c:?}"), format!("{r:?}")] {
        assert!(!shown.contains("tpuf_secret"), "{shown}");
        assert!(shown.contains("[redacted]"), "{shown}");
    }
}
