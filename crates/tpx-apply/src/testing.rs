//! Test support: records, an applier wired to the mock turbopuffer's
//! router in process and the fake resolver, and a transport that answers
//! from a script before handing over to the mock.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http_body_util::BodyExt as _;
use serde_json::Value;
use tower::ServiceExt as _;
use tpx_core::capture::{CaptureRecord, RecordMeta};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};
use tpx_mock_tpuf::{Config, Mock};
use tpx_testkit::FakeResolver;

use crate::claim::{Claims, StoreClaims};
use crate::credentials::CredentialFiles;
use crate::identity::HeaderIdentity;
use crate::transport::{Reply, Request, Transport, TransportError};
use crate::{Applier, Options, Retry, Verdict};

/// The key in the file the mock resolver's `secret_ref` names.
pub(crate) const KEY: &str = "tpuf-key-for-tests";

/// The endpoint the mock answers for region `local`.
pub(crate) const ENDPOINT: &str = "http://tp.local";

/// A captured record of `tenant` in `logical` on `route`.
pub(crate) fn record(
    tenant: &str,
    logical: &str,
    route: Route,
    id: &str,
    body: &str,
) -> CaptureRecord {
    CaptureRecord {
        meta: RecordMeta {
            request_id: id.to_owned(),
            record_id: None,
            tenant: TenantId::parse(tenant).unwrap(),
            logical: LogicalNamespace::parse(logical).unwrap(),
            physical: PhysicalNamespace::parse(&format!("t_{tenant}__{logical}")).unwrap(),
            region: Region::parse("local").unwrap(),
            route,
            method: "POST".to_owned(),
            captured_at: SystemTime::UNIX_EPOCH,
            status: Some(200),
            content_type: Some("application/json".to_owned()),
            claim_check: None,
            dead_letter: None,
        },
        value: body.as_bytes().to_vec(),
    }
}

/// A logical namespace.
pub(crate) fn ns(s: &str) -> LogicalNamespace {
    LogicalNamespace::parse(s).unwrap()
}

/// Backoff of 10 ms doubling to 40 ms, three sends.
pub(crate) const RETRY: Retry = Retry {
    initial: Duration::from_millis(10),
    max: Duration::from_millis(40),
    max_attempts: 3,
};

/// Sends to the mock's router, after answering from `script` while it
/// lasts, and counts sends.
pub(crate) struct MockTransport {
    pub(crate) mock: Arc<Mock>,
    pub(crate) script: Mutex<VecDeque<Result<Reply, TransportError>>>,
    /// Scripted answers for URLs ending in a given path, taken first.
    pub(crate) by_path: Mutex<Vec<(String, u16)>>,
    pub(crate) sent: Mutex<Vec<String>>,
}

impl MockTransport {
    pub(crate) fn new() -> Self {
        let mock = Arc::new(Mock::new(Config::default()).unwrap().with_tokio_timer());
        Self {
            mock,
            script: Mutex::new(VecDeque::new()),
            by_path: Mutex::new(Vec::new()),
            sent: Mutex::new(Vec::new()),
        }
    }

    /// Answer `status` to the next send.
    pub(crate) fn then(&self, status: u16, retry_after: Option<Duration>) {
        self.script.lock().unwrap().push_back(Ok(Reply {
            status,
            retry_after,
            body: Bytes::from_static(br#"{"error":"scripted"}"#),
        }));
    }
}

/// `Bearer <key>`, built without a formatting macro (`xtask secrets`).
fn bearer(req: &Request) -> Vec<u8> {
    let mut v = b"Bearer ".to_vec();
    v.extend_from_slice(req.api_key.expose().as_bytes());
    v
}

impl Transport for MockTransport {
    async fn send(&self, req: &Request) -> Result<Reply, TransportError> {
        self.sent.lock().unwrap().push(req.url.clone());
        let hit = {
            let mut by_path = self.by_path.lock().unwrap();
            let at = by_path
                .iter()
                .position(|(p, _)| req.url.ends_with(p.as_str()));
            at.map(|i| by_path.remove(i).1)
        };
        if let Some(status) = hit {
            return Ok(Reply {
                status,
                retry_after: None,
                body: Bytes::new(),
            });
        }
        if let Some(r) = self.script.lock().unwrap().pop_front() {
            return r;
        }
        let path = req
            .url
            .strip_prefix(ENDPOINT)
            .ok_or_else(|| TransportError("no such endpoint".into()))?;
        let mut b = axum::http::Request::builder()
            .method(req.method)
            .uri(path)
            .header("authorization", bearer(req));
        if let Some(ct) = &req.content_type {
            b = b.header("content-type", ct);
        }
        let http = b
            .body(axum::body::Body::from(req.body.clone()))
            .map_err(|e| TransportError(e.to_string()))?;
        let resp = Arc::clone(&self.mock)
            .router()
            .oneshot(http)
            .await
            .map_err(|e| TransportError(e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| TransportError(e.to_string()))?
            .to_bytes();
        Ok(Reply {
            status,
            retry_after: None,
            body,
        })
    }
}

/// One resolve: the logical namespace and the headers.
pub(crate) type Seen = (String, Vec<(String, String)>);

/// The fake resolver, noting each request's namespace and headers (values
/// in the clear: test data only).
#[derive(Default)]
pub(crate) struct Recording {
    pub(crate) fake: FakeResolver,
    pub(crate) seen: Mutex<Vec<Seen>>,
}

impl Recording {
    pub(crate) fn calls(&self) -> u64 {
        self.fake.calls()
    }

    pub(crate) fn set_down(&self, down: bool) {
        self.fake.set_down(down);
    }
}

impl tpx_core::Resolver for Recording {
    async fn resolve(
        &self,
        req: tpx_core::ResolveRequest,
    ) -> Result<tpx_core::Resolved, tpx_core::ResolveError> {
        let headers = req
            .headers
            .iter()
            .map(|h| {
                let v = String::from_utf8_lossy(h.value.expose()).into_owned();
                (h.name.to_string(), v)
            })
            .collect();
        let ns = req
            .logical_namespace
            .as_ref()
            .map_or(String::new(), |n| n.as_str().to_owned());
        self.seen.lock().unwrap().push((ns, headers));
        self.fake.resolve(req).await
    }
}

/// An applier on the fake resolver and the mock, with its key file.
pub(crate) struct Rig {
    pub(crate) applier: Applier<Recording, MockTransport>,
    _dir: tempfile::TempDir,
}

impl Rig {
    pub(crate) fn resolver(&self) -> &Recording {
        self.applier.resolver()
    }

    pub(crate) fn transport(&self) -> &MockTransport {
        self.applier.transport()
    }

    pub(crate) fn mock(&self) -> &Mock {
        &self.transport().mock
    }
}

/// An applier presenting the record's tenant as `x-tenant`, with `edit`
/// applied to its options and `claims` for claim checks.
pub(crate) fn rig_with(edit: impl FnOnce(&mut Options), claims: Arc<dyn Claims>) -> Rig {
    rig_identity(HeaderIdentity::new().tenant_as("x-tenant"), edit, claims)
}

/// [`rig_with`] with another identity.
pub(crate) fn rig_identity(
    identity: HeaderIdentity,
    edit: impl FnOnce(&mut Options),
    claims: Arc<dyn Claims>,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tpuf-local");
    std::fs::write(&path, format!("{KEY}\n")).unwrap();
    let files = CredentialFiles::new(BTreeMap::from([("tpuf-local".to_owned(), path)]));
    let mut options = Options::new(
        BTreeMap::from([(Region::parse("local").unwrap(), format!("{ENDPOINT}/"))]),
        RETRY,
    );
    edit(&mut options);
    let applier = Applier::new(
        Recording::default(),
        MockTransport::new(),
        Arc::new(identity),
        Arc::new(files),
        claims,
        options,
    );
    Rig { applier, _dir: dir }
}

/// [`rig_with`] with default options and no claim store.
pub(crate) fn rig() -> Rig {
    rig_with(|_| {}, no_claims())
}

/// A claim store holding nothing.
pub(crate) fn no_claims() -> Arc<dyn Claims> {
    Arc::new(StoreClaims::new(
        Arc::new(object_store::memory::InMemory::new()),
        "mem://",
    ))
}

pub(crate) const ROWS: &str = r#"{"upsert_rows":[{"id":1,"v":"a"},{"id":2,"v":"b"}]}"#;

pub(crate) fn write(tenant: &str, logical: &str, body: &str) -> CaptureRecord {
    record(tenant, logical, Route::Write, "r1", body)
}

/// What the mock recorded for turbopuffer routes: method, path, the
/// `authorization` header and the body.
pub(crate) fn sent(r: &Rig) -> Vec<(String, String, String, Value)> {
    r.mock()
        .recorded()
        .into_iter()
        .filter(|x| !x.path.starts_with("/_mock"))
        .map(|x| {
            let auth = x
                .headers
                .iter()
                .find(|(n, _)| n == "authorization")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            (x.method, x.path, auth, x.body)
        })
        .collect()
}

pub(crate) fn applied(v: &Verdict) -> bool {
    matches!(v, Verdict::Applied { status: 200, .. })
}
