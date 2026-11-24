//! Golden records: what the P09 bridge publishes, as `rpk topic consume
//! --format json` prints it, decoded by the replayer. Re-encoding each one
//! gives back its headers byte for byte, so the fixture is the bridge's
//! encoding and not a guess at it.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use serde_json::Value;
use tpx_core::capture::CaptureRecord;
use tpx_core::{LogicalNamespace, Route, TenantId};
use tpx_replay::config::Selector;
use tpx_replay::record::{Polled, Selected};

fn golden() -> Vec<Polled> {
    let text = include_str!("golden/records.json");
    let v: Vec<Value> = serde_json::from_str(text).unwrap();
    let s = |v: &Value| v.as_str().unwrap().to_owned();
    v.iter()
        .map(|r| Polled {
            partition: i32::try_from(r["partition"].as_i64().unwrap()).unwrap(),
            offset: r["offset"].as_i64().unwrap(),
            key: s(&r["key"]).into_bytes(),
            headers: r["headers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| (s(&h["key"]), s(&h["value"]).into_bytes()))
                .collect(),
            value: s(&r["value"]).into_bytes(),
        })
        .collect()
}

fn selector() -> Selector {
    let ns = |s| LogicalNamespace::parse(s).unwrap();
    Selector::Logical {
        tenant: TenantId::parse("region-b-acme").unwrap(),
        namespaces: BTreeMap::from([
            (ns("orders"), ns("orders_copy")),
            (ns("big"), ns("big_copy")),
        ]),
    }
}

#[test]
fn golden_records_decode_and_re_encode_to_the_same_headers() {
    let mut routes = Vec::new();
    for p in golden() {
        let Selected::Chosen { record, target } = selector().select(&p) else {
            panic!("not chosen: {p:?}")
        };
        let again: Vec<(String, Vec<u8>)> = record
            .headers()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.into_bytes()))
            .collect();
        assert_eq!(again, p.headers, "{p:?}");
        assert_eq!(record.key().as_bytes(), p.key.as_slice());
        let back = CaptureRecord::decode(
            &p.key,
            again.iter().map(|(k, v)| (k.as_str(), v.as_slice())),
            p.value.clone(),
        )
        .unwrap();
        assert_eq!(back, *record);
        routes.push((record.meta.route, target.as_str().to_owned()));
    }
    assert_eq!(
        routes,
        [
            (Route::Write, "orders_copy".to_owned()),
            (Route::Write, "big_copy".to_owned()),
            (Route::DeleteNamespace, "orders_copy".to_owned()),
        ]
    );
}

#[test]
fn the_claim_checked_golden_record_carries_its_url_and_digest() {
    let p = golden().remove(1);
    let Selected::Chosen { record, .. } = selector().select(&p) else {
        panic!()
    };
    let c = record.meta.claim_check.unwrap();
    assert!(
        c.url
            .starts_with("file:///var/lib/tpx-bridge/claims/t_region-b-acme__big/")
    );
    assert_eq!(c.sha256[0], 0x2c);
    assert!(record.value.is_empty());
}
