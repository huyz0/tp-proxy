//! Helpers shared by the `write` and `isolation` Docker tiers (P08).

use serde_json::{Value, json};

use super::{Stack, code};

/// The key the mock resolver's full grant names for `tenant`.
pub fn key(tenant: &str) -> String {
    format!("arn:aws:kms:local:000000000000:key/{tenant}")
}

/// A write as close to turbopuffer's 256 MiB limit as the mock reads: rows
/// of 1 MiB blobs and one padding row. The brain adds the encryption
/// member, so the client's body stops 4 KiB short of the limit.
pub fn big_write() -> Vec<u8> {
    let target = (256 << 20) - (4 << 10);
    let mut body = Vec::with_capacity(target);
    body.extend_from_slice(b"{\"upsert_rows\":[");
    let blob = "x".repeat(1 << 20);
    let mut id = 1;
    while body.len() + blob.len() + 64 < target {
        if id > 1 {
            body.push(b',');
        }
        body.extend_from_slice(format!(r#"{{"id":{id},"blob":"{blob}"}}"#).as_bytes());
        id += 1;
    }
    let pad = target - body.len() - 32;
    body.extend_from_slice(format!(r#",{{"id":0,"blob":"{}"}}]}}"#, "y".repeat(pad)).as_bytes());
    body
}

/// The requests the mock received for physical namespace `ns`.
pub async fn received(s: &Stack, ns: &str) -> Vec<Value> {
    let path = format!("/v2/namespaces/{ns}");
    s.recorded()
        .await
        .into_iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.starts_with(&path)))
        .collect()
}

/// The `encryption` member the full grant gets for `tenant`.
pub fn member(tenant: &str) -> Value {
    json!({"mode": "customer-managed", "key_name": key(tenant),
           "encryption_context": {"tenant": tenant}})
}

/// Whether a client `encryption` was refused and left `ns` uncreated. A
/// check, not a test, so prove mode can run it with the module bypassed.
pub async fn encryption_refused(
    s: &Stack,
    base: &str,
    tenant: Option<&str>,
    ns: &str,
    physical: &str,
) -> Result<(), String> {
    let body = json!({"upsert_rows": [{"id": 1}],
        "encryption": {"mode": "customer-managed", "key_name": "attacker-key"}});
    let r = s
        .send_raw(
            base,
            &format!("/v2/namespaces/{ns}"),
            tenant,
            &[],
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    if r.status != 400 || code(&r.body) != "encryption_is_managed" {
        return Err(format!(
            "client encryption answered {} {:?}",
            r.status, r.body
        ));
    }
    let meta = s.direct_mock().await.metadata(physical).await.unwrap();
    if meta.status != 404 {
        return Err(format!("{physical} exists after a refused write"));
    }
    Ok(())
}

/// Whether tenant `attacker`'s copy from `source` left its own `dst`
/// without the victim's rows. A check, so prove mode can run it bypassed.
pub async fn copy_isolated(
    s: &Stack,
    base: &str,
    tenant: Option<&str>,
    source: &str,
    dst: &str,
) -> Result<(), String> {
    let body = json!({"copy_from_namespace": {"source_namespace": source, "source_api_key": "stolen-key"}});
    let r = s
        .send_raw(
            base,
            &format!("/v2/namespaces/{dst}"),
            tenant,
            &[],
            serde_json::to_vec(&body).unwrap(),
        )
        .await;
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10});
    let rows = s.direct_mock().await.query(dst, &q).await.unwrap();
    if r.status == 200 || rows.status == 200 {
        return Err(format!(
            "copy from {source} answered {}; {dst} answers {}",
            r.status, rows.status
        ));
    }
    Ok(())
}
