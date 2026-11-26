use std::time::{Duration, UNIX_EPOCH};

use proptest::prelude::*;

use super::*;

fn meta() -> RecordMeta {
    RecordMeta {
        request_id: "4b7e0c1a-2f7d-4c55-9d63-0a1b2c3d4e5f".into(),
        record_id: None,
        tenant: TenantId::parse("acme").unwrap(),
        logical: LogicalNamespace::parse("orders").unwrap(),
        physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
        region: Region::parse("b").unwrap(),
        route: Route::Write,
        method: "POST".into(),
        captured_at: UNIX_EPOCH + Duration::from_millis(1_795_536_794_123),
        status: Some(200),
        content_type: Some("application/json".into()),
        claim_check: None,
        dead_letter: None,
    }
}

fn record() -> CaptureRecord {
    CaptureRecord {
        meta: meta(),
        value: br#"{"encryption":{"mode":"customer-managed","key_name":"k"},"upsert_rows":[]}"#
            .to_vec(),
    }
}

fn decode(r: &CaptureRecord) -> Result<CaptureRecord, DecodeError> {
    let h = r.headers();
    CaptureRecord::decode(
        r.key().as_bytes(),
        h.iter().map(|(k, v)| (*k, v.as_bytes())),
        r.value.clone(),
    )
}

/// The v1 wire shape, byte for byte: what P10 and every consumer read.
#[test]
fn the_v1_headers_are_the_golden_ones() {
    let r = record();
    assert_eq!(r.key(), "t_acme__orders");
    let got: Vec<String> = r
        .headers()
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    assert_eq!(
        got,
        [
            "tpx-version: 1",
            "request-id: 4b7e0c1a-2f7d-4c55-9d63-0a1b2c3d4e5f",
            "tenant-id: acme",
            "logical-ns: orders",
            "physical-ns: t_acme__orders",
            "region: b",
            "route: write",
            "method: POST",
            "captured-at: 2026-11-24T16:13:14.123Z",
            "status: 200",
            "content-type: application/json",
        ]
    );
    let mut c = record();
    c.value.clear();
    c.meta.claim_check = Some(ClaimCheck {
        url: "s3://bucket/t_acme__orders/r1".into(),
        sha256: [0xab; 32],
    });
    c.meta.status = None;
    c.meta.content_type = None;
    c.meta.dead_letter = Some(DeadLetterReason::NoOutcome);
    let tail: Vec<String> = c.headers()[9..]
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    assert_eq!(
        tail,
        [
            "claim-check: s3://bucket/t_acme__orders/r1".to_owned(),
            format!("body-sha256: {}", "ab".repeat(32)),
            "dead-letter-reason: no_outcome".to_owned(),
        ]
    );
    assert_eq!(decode(&c).unwrap(), c);
}

#[test]
fn a_record_decodes_to_itself_and_ignores_unknown_headers() {
    let r = record();
    assert_eq!(decode(&r).unwrap(), r);
    let mut h = r.headers();
    h.push(("x-future", "1".into()));
    let got = CaptureRecord::decode(
        r.key().as_bytes(),
        h.iter().map(|(k, v)| (*k, v.as_bytes())),
        r.value.clone(),
    )
    .unwrap();
    assert_eq!(got, r);
}

fn decode_with(
    edit: impl Fn(&mut Vec<(&'static str, String)>),
) -> Result<CaptureRecord, DecodeError> {
    let r = record();
    let mut h = r.headers();
    edit(&mut h);
    CaptureRecord::decode(
        r.key().as_bytes(),
        h.iter().map(|(k, v)| (*k, v.as_bytes())),
        Vec::new(),
    )
}

fn set(h: &mut [(&'static str, String)], name: &str, v: &str) {
    for (k, val) in h.iter_mut() {
        if *k == name {
            *val = v.to_owned();
        }
    }
}

#[test]
fn bad_records_are_refused_with_the_header_named() {
    assert_eq!(
        decode_with(|h| set(h, header::VERSION, "2")),
        Err(DecodeError::Version("2".into()))
    );
    assert_eq!(
        decode_with(|h| h.retain(|(k, _)| *k != header::TENANT_ID)),
        Err(DecodeError::Missing(header::TENANT_ID))
    );
    assert_eq!(
        decode_with(|h| h.retain(|(k, _)| *k != header::STATUS)),
        Err(DecodeError::Missing(header::STATUS))
    );
    for (name, bad) in [
        (header::ROUTE, "query"),
        (header::ROUTE, "nope"),
        (header::STATUS, "2x0"),
        (header::CAPTURED_AT, "2026-11-24 16:13:14Z"),
        (header::TENANT_ID, ""),
        (header::REGION, "a b"),
        (header::REQUEST_ID, ""),
        (header::METHOD, ""),
        (header::LOGICAL_NS, "a/b"),
    ] {
        assert_eq!(
            decode_with(|h| set(h, name, bad)),
            Err(DecodeError::Invalid(name)),
            "{name}={bad}"
        );
    }
    assert_eq!(
        decode_with(|h| set(h, header::PHYSICAL_NS, "t_other")),
        Err(DecodeError::KeyMismatch)
    );
    assert_eq!(
        decode_with(|h| h.push((header::DEAD_LETTER_REASON, "bored".into()))),
        Err(DecodeError::Invalid(header::DEAD_LETTER_REASON))
    );
    assert_eq!(
        decode_with(|h| h.push((header::CLAIM_CHECK, "file:///x".into()))),
        Err(DecodeError::Missing(header::BODY_SHA256))
    );
    assert_eq!(
        decode_with(|h| {
            h.push((header::CLAIM_CHECK, "file:///x".into()));
            h.push((header::BODY_SHA256, "AB".repeat(32)));
        }),
        Err(DecodeError::Invalid(header::BODY_SHA256))
    );
    let r = record();
    let not_utf8: [(&str, &[u8]); 1] = [(header::TENANT_ID, &[0xff])];
    assert_eq!(
        CaptureRecord::decode(r.key().as_bytes(), not_utf8, Vec::new()),
        Err(DecodeError::Invalid(header::TENANT_ID))
    );
}

#[test]
fn a_claim_check_digest_must_be_64_hex_digits() {
    assert_eq!(
        decode_with(|h| {
            h.push((header::CLAIM_CHECK, "file:///x".into()));
            h.push((header::BODY_SHA256, "ab".repeat(31)));
        }),
        Err(DecodeError::Invalid(header::BODY_SHA256))
    );
}

/// A header v1 does not know is ignored, even when it is not UTF-8.
#[test]
fn an_unknown_header_that_is_not_utf8_is_ignored() {
    let r = record();
    let pairs = r.headers();
    let with_unknown = pairs
        .iter()
        .map(|(k, v)| (*k, v.as_bytes()))
        .chain([("x-other", &[0xff][..])]);
    assert_eq!(
        CaptureRecord::decode(r.key().as_bytes(), with_unknown, r.value.clone()),
        Ok(r.clone())
    );
}

#[test]
fn debug_shows_the_value_length_not_the_body() {
    let s = format!("{:?}", record());
    assert!(s.contains("value_len: 74"), "{s}");
    assert!(!s.contains("upsert_rows"), "{s}");
}

#[test]
fn dead_letter_reasons_round_trip() {
    for r in DeadLetterReason::ALL {
        assert_eq!(DeadLetterReason::parse(r.as_str()), Some(r));
    }
    assert_eq!(DeadLetterReason::parse("x"), None);
}

#[test]
fn timestamps_format_and_parse_exactly() {
    assert_eq!(rfc3339_millis(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    let leap = UNIX_EPOCH + Duration::from_hours(264_396) + Duration::from_millis(7);
    assert_eq!(rfc3339_millis(leap), "2000-02-29T12:00:00.007Z");
    assert_eq!(parse_rfc3339_millis("2000-02-29T12:00:00.007Z"), Some(leap));
    for bad in [
        "2026-02-30T00:00:00.000Z",
        "2026-13-01T00:00:00.000Z",
        "2026-00-01T00:00:00.000Z",
        "2026-01-00T00:00:00.000Z",
        "2026-01-01T24:00:00.000Z",
        "2026-01-01T00:60:00.000Z",
        "2026-01-01T00:00:60.000Z",
        "2026-01-01T00:00:00.000",
        "2026-01-01T00:00:00.00Z0",
        "2026-01-01t00:00:00.000Z",
        "+026-01-01T00:00:00.000Z",
        "2026-01-01T00:00:00Z",
    ] {
        assert_eq!(parse_rfc3339_millis(bad), None, "{bad}");
    }
    assert_eq!(
        rfc3339_millis(UNIX_EPOCH - Duration::from_secs(1)),
        "1970-01-01T00:00:00.000Z"
    );
}

/// Days around century and leap boundaries, where the civil arithmetic's
/// correction terms matter, each against its day number.
#[test]
fn century_and_leap_days_are_named_and_parsed_exactly() {
    for (date, day) in [
        ("2100-02-28", 47_540),
        ("2100-03-01", 47_541),
        ("2101-02-28", 47_905),
        ("2101-03-01", 47_906),
        ("2104-02-29", 49_001),
        ("2200-02-28", 84_064),
        ("2200-03-01", 84_065),
        ("2300-03-01", 120_589),
        ("2399-12-31", 157_053),
        ("2400-02-29", 157_113),
        ("2400-03-01", 157_114),
    ] {
        let t = UNIX_EPOCH + Duration::from_hours(day * 24);
        let text = format!("{date}T00:00:00.000Z");
        assert_eq!(rfc3339_millis(t), text);
        assert_eq!(parse_rfc3339_millis(&text), Some(t), "{text}");
    }
    assert_eq!(parse_rfc3339_millis("2100-02-29T00:00:00.000Z"), None);
}

/// Each separator and field is checked on its own, not only in company.
#[test]
fn one_wrong_separator_or_signed_field_is_enough_to_refuse() {
    let good = "2026-11-24T16:13:14.123Z";
    assert!(parse_rfc3339_millis(good).is_some());
    for at in [4, 7, 10, 13, 16, 19, 23] {
        let mut b = good.as_bytes().to_vec();
        b[at] = b'0';
        let bad = String::from_utf8(b).unwrap();
        assert_eq!(parse_rfc3339_millis(&bad), None, "{bad}");
    }
    for bad in ["2026-+1-24T16:13:14.123Z", "2026-11-24T+6:13:14.123Z"] {
        assert_eq!(parse_rfc3339_millis(bad), None, "{bad}");
    }
}

#[test]
fn acks_resolve_to_what_they_were_given() {
    let ready = Ack::ready(Err(ProduceError::Full));
    assert_eq!(format!("{ready:?}"), "Ack");
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut ack = std::pin::pin!(ready);
    assert_eq!(
        ack.as_mut().poll(&mut cx),
        std::task::Poll::Ready(Err(ProduceError::Full))
    );
}

proptest! {
    #[test]
    fn any_valid_record_round_trips(
        millis in 0u64..32_503_680_000_000,
        status in proptest::option::of(100u16..600),
        id in "[a-zA-Z0-9-]{1,40}",
        ct in proptest::option::of("[a-z/+.-]{1,30}"),
        body in proptest::collection::vec(any::<u8>(), 0..64),
        route in prop::sample::select(Route::ALL.into_iter().filter(|r| r.is_captured()).collect::<Vec<_>>()),
    ) {
        let mut r = record();
        r.meta.captured_at = UNIX_EPOCH + Duration::from_millis(millis);
        r.meta.status = status;
        r.meta.dead_letter = status.is_none().then_some(DeadLetterReason::NoOutcome);
        r.meta.request_id = id;
        r.meta.content_type = ct;
        r.meta.route = route;
        r.value = body;
        prop_assert_eq!(decode(&r).unwrap(), r);
    }
}

#[test]
fn every_digest_byte_round_trips_through_its_hex() {
    let mut c = record();
    c.value.clear();
    c.meta.claim_check = Some(ClaimCheck {
        url: "gs://bucket/t_acme__orders/r2".into(),
        sha256: std::array::from_fn(|i| u8::try_from(i * 37 % 256).unwrap()),
    });
    let back = decode(&c).unwrap();
    assert_eq!(back, c);
}

#[test]
fn p16_ac2_a_record_id_names_one_write_and_is_what_consumers_dedupe_by() {
    let mut r = record();
    assert_eq!(r.meta.dedupe_key(), r.meta.request_id, "an old record");
    r.meta.record_id = Some("9f00c1d2e3a4b5c6".into());
    assert_eq!(r.meta.dedupe_key(), "9f00c1d2e3a4b5c6");
    let names: Vec<&str> = r.headers().iter().map(|(k, _)| *k).collect();
    assert_eq!(names[8..11], ["captured-at", "record-id", "status"]);
    assert_eq!(decode(&r).unwrap(), r);
    assert_eq!(
        decode_with(|h| h.push((header::RECORD_ID, String::new()))),
        Err(DecodeError::Invalid(header::RECORD_ID))
    );
}
