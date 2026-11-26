use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

use tpx_core::capture::{CaptureRecord, ClaimCheck, DeadLetterReason, RecordMeta};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

use super::*;

pub(crate) fn meta(tenant: &str, logical: &str) -> RecordMeta {
    RecordMeta {
        request_id: "rid-1".into(),
        record_id: None,
        tenant: TenantId::parse(tenant).unwrap(),
        logical: LogicalNamespace::parse(logical).unwrap(),
        physical: PhysicalNamespace::parse(&format!("t_{tenant}__{logical}")).unwrap(),
        region: Region::parse("b").unwrap(),
        route: Route::Write,
        method: "POST".into(),
        captured_at: UNIX_EPOCH + Duration::from_millis(1_764_000_000_123),
        status: Some(200),
        content_type: Some("application/json".into()),
        claim_check: None,
        dead_letter: None,
    }
}

/// A record encoded exactly as the bridge writes it.
pub(crate) fn polled(m: RecordMeta, value: &[u8]) -> Polled {
    let r = CaptureRecord {
        meta: m,
        value: value.to_vec(),
    };
    Polled {
        partition: 0,
        offset: 0,
        key: r.key().as_bytes().to_vec(),
        headers: r
            .headers()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.into_bytes()))
            .collect(),
        value: r.value,
    }
}

fn logical() -> Selector {
    Selector::Logical {
        tenant: TenantId::parse("acme").unwrap(),
        namespaces: BTreeMap::from([(
            LogicalNamespace::parse("orders").unwrap(),
            LogicalNamespace::parse("orders_copy").unwrap(),
        )]),
    }
}

fn physical() -> Selector {
    Selector::Physical {
        namespaces: BTreeMap::from([(
            PhysicalNamespace::parse("t_acme__orders").unwrap(),
            LogicalNamespace::parse("copy").unwrap(),
        )]),
    }
}

fn target(s: &Selected) -> Option<&str> {
    match s {
        Selected::Chosen { target, .. } => Some(target.as_str()),
        _ => None,
    }
}

#[test]
fn a_selected_record_is_chosen_with_its_target() {
    let p = polled(meta("acme", "orders"), b"{}");
    let s = logical().select(&p);
    assert_eq!(target(&s), Some("orders_copy"));
    let Selected::Chosen { record, .. } = s else {
        unreachable!()
    };
    assert_eq!(record.value, b"{}");
    assert_eq!(record.meta, meta("acme", "orders"));
    assert_eq!(target(&physical().select(&p)), Some("copy"));
}

#[test]
fn records_of_other_tenants_and_namespaces_are_ignored() {
    for m in [meta("globex", "orders"), meta("acme", "users")] {
        assert!(matches!(
            logical().select(&polled(m.clone(), b"")),
            Selected::Ignored
        ));
        assert!(matches!(
            physical().select(&polled(m, b"")),
            Selected::Ignored
        ));
    }
}

#[test]
fn a_dead_letter_or_a_non_2xx_record_is_not_replayable() {
    let mut dl = meta("acme", "orders");
    dl.status = None;
    dl.dead_letter = Some(DeadLetterReason::NoOutcome);
    let mut refused = meta("acme", "orders");
    refused.status = Some(429);
    for m in [dl, refused] {
        assert!(matches!(
            logical().select(&polled(m, b"")),
            Selected::NotReplayable
        ));
    }
}

#[test]
fn an_undecodable_record_fails_only_when_it_may_be_the_jobs() {
    let version = |p: &mut Polled, v: &str| {
        for (k, val) in &mut p.headers {
            if k == "tpx-version" {
                *val = v.as_bytes().to_vec();
            }
        }
    };
    let mut mine = polled(meta("acme", "orders"), b"");
    version(&mut mine, "2");
    assert!(matches!(logical().select(&mine), Selected::Undecodable(_)));
    assert!(matches!(physical().select(&mine), Selected::Undecodable(_)));
    let mut theirs = polled(meta("globex", "orders"), b"");
    version(&mut theirs, "2");
    assert!(matches!(logical().select(&theirs), Selected::Ignored));
    assert!(matches!(physical().select(&theirs), Selected::Ignored));
    // No tenant header at all: it may be anyone's, so it fails.
    let bare = Polled {
        partition: 0,
        offset: 0,
        key: b"t_acme__orders".to_vec(),
        headers: Vec::new(),
        value: Vec::new(),
    };
    assert!(matches!(logical().select(&bare), Selected::Undecodable(_)));
}

#[test]
fn debug_shows_the_value_length_only() {
    let mut m = meta("acme", "orders");
    m.claim_check = Some(ClaimCheck {
        url: "file:///c/x".into(),
        sha256: [0; 32],
    });
    let p = polled(m, b"secret-row-data");
    let text = format!("{p:?}");
    assert!(
        text.contains("value_len: 15") && text.contains("t_acme__orders"),
        "{text}"
    );
    assert!(!text.contains("secret-row-data"), "{text}");
}
