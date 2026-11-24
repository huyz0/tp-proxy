//! Claim checks: a body over the bridge's inline cap is an object, and the
//! record carries its URL and SHA-256. The replayer reads it back and sends
//! it only if the digest matches (P10-AC4). URLs are `file://`, `s3://` or
//! `gs://`; cloud credentials come from the environment, as the bridge's
//! do. The reader is its own code, not the bridge's: the two crates sit on
//! one layer (ADR 0027).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use object_store::ObjectStore;
use object_store::path::Path as ObjectPath;
use sha2::{Digest as _, Sha256};
use tpx_core::capture::ClaimCheck;

/// Why a claim-checked body could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClaimError {
    /// The object could not be read: a bad URL, a missing object, a store
    /// that refused.
    #[error("claim check unreadable: {0}")]
    Unreadable(String),
    /// The object's SHA-256 is not the record's.
    #[error("claim check object does not match its SHA-256")]
    Mismatch,
}

/// A boxed future, so [`Claims`] can be a trait object.
pub type ClaimFuture<'a> = Pin<Box<dyn Future<Output = Result<Bytes, ClaimError>> + Send + 'a>>;

/// Reads claim-checked objects.
pub trait Claims: Send + Sync {
    /// The object at `url`, unverified.
    fn get<'a>(&'a self, url: &'a str) -> ClaimFuture<'a>;
}

/// The body `claim` names, verified against its SHA-256.
///
/// # Errors
///
/// The object cannot be read, or its digest differs.
pub async fn resolve(claims: &dyn Claims, claim: &ClaimCheck) -> Result<Bytes, ClaimError> {
    let body = claims.get(&claim.url).await?;
    let digest: [u8; 32] = Sha256::digest(&body).into();
    if digest == claim.sha256 {
        Ok(body)
    } else {
        Err(ClaimError::Mismatch)
    }
}

/// Builds the store a URL names, then reads the object from it.
#[derive(Debug, Clone, Copy, Default)]
pub struct UrlClaims;

impl UrlClaims {
    /// The store and path `url` names. Exposed so tests can check which
    /// URLs are understood without reading anything.
    ///
    /// # Errors
    ///
    /// Not a URL, or a scheme this build cannot read.
    pub fn store(url: &str) -> Result<(Box<dyn ObjectStore>, ObjectPath), ClaimError> {
        let parsed = url::Url::parse(url).map_err(|e| ClaimError::Unreadable(e.to_string()))?;
        if !matches!(parsed.scheme(), "file" | "s3" | "gs") {
            return Err(ClaimError::Unreadable(format!(
                "scheme {} is not file, s3 or gs",
                parsed.scheme()
            )));
        }
        object_store::parse_url_opts(&parsed, std::env::vars())
            .map_err(|e| ClaimError::Unreadable(e.to_string()))
    }
}

impl Claims for UrlClaims {
    fn get<'a>(&'a self, url: &'a str) -> ClaimFuture<'a> {
        Box::pin(async move {
            let (store, path) = Self::store(url)?;
            read(&*store, &path).await
        })
    }
}

async fn read(store: &dyn ObjectStore, path: &ObjectPath) -> Result<Bytes, ClaimError> {
    let unreadable = |e: object_store::Error| ClaimError::Unreadable(e.to_string());
    store
        .get_opts(path, object_store::GetOptions::default())
        .await
        .map_err(unreadable)?
        .bytes()
        .await
        .map_err(unreadable)
}

/// One store for every URL with a given prefix: an in-memory store in
/// tests, or any `object_store` backend.
#[derive(Debug, Clone)]
pub struct StoreClaims {
    store: Arc<dyn ObjectStore>,
    base: String,
}

impl StoreClaims {
    /// Objects of `store`, named by URL `base` + path.
    #[must_use]
    pub fn new(store: Arc<dyn ObjectStore>, base: &str) -> Self {
        Self {
            store,
            base: base.to_owned(),
        }
    }
}

impl Claims for StoreClaims {
    fn get<'a>(&'a self, url: &'a str) -> ClaimFuture<'a> {
        Box::pin(async move {
            let name = url
                .strip_prefix(&self.base)
                .ok_or_else(|| ClaimError::Unreadable("a URL of another store".into()))?;
            read(&*self.store, &ObjectPath::from(name)).await
        })
    }
}

#[cfg(test)]
mod tests {
    use object_store::memory::InMemory;
    use object_store::{ObjectStoreExt as _, PutPayload};

    use super::*;

    fn claim(url: &str, body: &[u8]) -> ClaimCheck {
        ClaimCheck {
            url: url.into(),
            sha256: Sha256::digest(body).into(),
        }
    }

    async fn memory() -> StoreClaims {
        let m = InMemory::new();
        m.put(
            &ObjectPath::from("t_acme__big/abc"),
            PutPayload::from_static(b"big body"),
        )
        .await
        .unwrap();
        StoreClaims::new(Arc::new(m), "s3://caps/")
    }

    #[tokio::test]
    async fn a_body_whose_digest_matches_is_returned() {
        let s = memory().await;
        let c = claim("s3://caps/t_acme__big/abc", b"big body");
        assert_eq!(resolve(&s, &c).await.unwrap(), "big body");
    }

    /// P10-AC4: an object that is not the one the record hashed is refused.
    #[tokio::test]
    async fn p10_ac4_an_object_failing_its_sha256_is_refused() {
        let s = memory().await;
        let c = claim("s3://caps/t_acme__big/abc", b"what was captured");
        assert_eq!(resolve(&s, &c).await, Err(ClaimError::Mismatch));
    }

    #[tokio::test]
    async fn a_missing_object_or_foreign_url_is_unreadable() {
        let s = memory().await;
        for url in ["s3://caps/t_acme__big/missing", "gs://other/x"] {
            let e = resolve(&s, &claim(url, b"")).await.unwrap_err();
            assert!(matches!(e, ClaimError::Unreadable(_)), "{url}: {e}");
        }
    }

    #[tokio::test]
    async fn file_urls_are_read_from_the_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t_acme__big").join("abc");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"on disk").unwrap();
        let url = format!("file://{}", path.display());
        assert_eq!(
            resolve(&UrlClaims, &claim(&url, b"on disk")).await.unwrap(),
            "on disk"
        );
        let gone = format!("file://{}/nope", dir.path().display());
        assert!(matches!(
            resolve(&UrlClaims, &claim(&gone, b"")).await,
            Err(ClaimError::Unreadable(_))
        ));
    }

    #[test]
    fn cloud_urls_build_a_store_and_other_schemes_are_refused() {
        assert!(UrlClaims::store("s3://caps/t_acme__big/abc").is_ok());
        for url in ["http://x/y", "not a url", "memory:///x"] {
            assert!(
                matches!(UrlClaims::store(url), Err(ClaimError::Unreadable(_))),
                "{url}"
            );
        }
    }
}
