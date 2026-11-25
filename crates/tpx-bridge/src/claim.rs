//! The claim-check store: a body over the inline cap is stored as an
//! object, and the record carries its URL and SHA-256 instead (ADR 0011).
//! Objects are named by content, `<prefix><physical-ns>/<sha256>`, so the
//! name needs nothing from the request and a retry writes the same object.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _, PutPayload, WriteMultipart};
use sha2::{Digest as _, Sha256};
use tpx_core::PhysicalNamespace;
use tpx_core::capture::ClaimCheck;

/// Where claim-checked bodies go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimConfig {
    /// A local directory (tests, single-node deployments).
    Local {
        /// The directory; created if absent.
        dir: PathBuf,
    },
    /// An S3 bucket; credentials and region from the environment.
    S3 {
        /// The bucket.
        bucket: String,
        /// Prepended to every object name.
        prefix: String,
    },
    /// A GCS bucket; credentials from the environment.
    Gcs {
        /// The bucket.
        bucket: String,
        /// Prepended to every object name.
        prefix: String,
    },
}

/// Why a body could not be stored or read back.
#[derive(Debug, thiserror::Error)]
pub enum ClaimError {
    /// The store refused or failed.
    #[error("claim-check store: {0}")]
    Store(#[from] object_store::Error),
    /// The local directory could not be created.
    #[error("claim-check directory: {0}")]
    Dir(#[from] std::io::Error),
    /// A URL this store did not write.
    #[error("not a claim-check URL of this store")]
    ForeignUrl,
}

/// A claim-check store.
#[derive(Debug, Clone)]
pub struct ClaimStore {
    store: Arc<dyn ObjectStore>,
    /// The URL an object name is appended to.
    base: String,
    prefix: String,
}

/// Lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

impl ClaimStore {
    /// The store `config` names.
    ///
    /// # Errors
    ///
    /// The directory cannot be created, or the cloud client cannot be built
    /// from the environment.
    pub fn new(config: &ClaimConfig) -> Result<Self, ClaimError> {
        match config {
            ClaimConfig::Local { dir } => Self::local(dir),
            ClaimConfig::S3 { bucket, prefix } => {
                let s3 = object_store::aws::AmazonS3Builder::from_env()
                    .with_bucket_name(bucket)
                    .build()?;
                Ok(Self::with_store(
                    Arc::new(s3),
                    format!("s3://{bucket}/"),
                    prefix,
                ))
            }
            ClaimConfig::Gcs { bucket, prefix } => {
                let gcs = object_store::gcp::GoogleCloudStorageBuilder::from_env()
                    .with_bucket_name(bucket)
                    .build()?;
                Ok(Self::with_store(
                    Arc::new(gcs),
                    format!("gs://{bucket}/"),
                    prefix,
                ))
            }
        }
    }

    fn local(dir: &Path) -> Result<Self, ClaimError> {
        std::fs::create_dir_all(dir)?;
        let dir = std::fs::canonicalize(dir)?;
        let fs = object_store::local::LocalFileSystem::new_with_prefix(&dir)?;
        let base = format!("file://{}/", dir.display());
        Ok(Self::with_store(Arc::new(fs), base, ""))
    }

    /// A store over any `object_store` backend, naming objects `base` +
    /// `prefix` + name.
    #[must_use]
    pub fn with_store(store: Arc<dyn ObjectStore>, base: String, prefix: &str) -> Self {
        Self {
            store,
            base,
            prefix: prefix.to_owned(),
        }
    }

    /// Store `body` for a record of `physical`.
    ///
    /// # Errors
    ///
    /// The store failed.
    pub async fn put(
        &self,
        physical: &PhysicalNamespace,
        body: Bytes,
    ) -> Result<ClaimCheck, ClaimError> {
        let sha256: [u8; 32] = Sha256::digest(&body).into();
        let name = self.named(physical, &sha256);
        self.store
            .put(
                &ObjectPath::from(name.as_str()),
                PutPayload::from_bytes(body),
            )
            .await?;
        Ok(ClaimCheck {
            url: format!("{}{name}", self.base),
            sha256,
        })
    }

    /// Start streaming a body for a record of `physical` into the store.
    /// `tag` names the upload while it is in progress (the request id), so
    /// two bridges writing one bucket never share an upload.
    ///
    /// # Errors
    ///
    /// The store refused to start the upload.
    pub async fn begin(
        &self,
        physical: &PhysicalNamespace,
        tag: &str,
    ) -> Result<Upload, ClaimError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let staging = ObjectPath::from(format!(
            "{}{}/partial/{}-{n}",
            self.prefix,
            physical.as_str(),
            hex(tag.as_bytes())
        ));
        let upload = self.store.put_multipart(&staging).await?;
        Ok(Upload {
            store: self.clone(),
            physical: physical.clone(),
            staging,
            writer: WriteMultipart::new_with_chunk_size(upload, PART_BYTES),
            hash: Sha256::new(),
        })
    }

    /// Delete an object this store wrote, for a body that will have no
    /// record.
    ///
    /// # Errors
    ///
    /// A URL of another store, or the store failed.
    pub async fn delete(&self, claim: &ClaimCheck) -> Result<(), ClaimError> {
        let name = claim
            .url
            .strip_prefix(&self.base)
            .ok_or(ClaimError::ForeignUrl)?;
        self.store.delete(&ObjectPath::from(name)).await?;
        Ok(())
    }

    fn named(&self, physical: &PhysicalNamespace, sha256: &[u8; 32]) -> String {
        format!("{}{}/{}", self.prefix, physical.as_str(), hex(sha256))
    }

    /// Read back an object this store wrote.
    ///
    /// # Errors
    ///
    /// A URL of another store, or the store failed.
    pub async fn get(&self, url: &str) -> Result<Bytes, ClaimError> {
        let name = url.strip_prefix(&self.base).ok_or(ClaimError::ForeignUrl)?;
        Ok(self
            .store
            .get(&ObjectPath::from(name))
            .await?
            .bytes()
            .await?)
    }
}

/// The size of each part of a streamed upload: S3's smallest part. A
/// streamed body holds at most [`PARTS_IN_FLIGHT`] parts and the one being
/// filled, whatever its size.
pub const PART_BYTES: usize = 5 << 20;

/// Parts of one streamed body uploading at once.
pub const PARTS_IN_FLIGHT: usize = 2;

/// A body on its way into the store. It is written under a staging name
/// while it streams, and renamed to its content name, `<sha256>`, once the
/// whole body is in and hashed.
pub struct Upload {
    store: ClaimStore,
    physical: PhysicalNamespace,
    staging: ObjectPath,
    writer: WriteMultipart,
    hash: Sha256,
}

impl std::fmt::Debug for Upload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upload")
            .field("staging", &self.staging)
            .finish_non_exhaustive()
    }
}

impl Upload {
    /// Append `data`, waiting while [`PARTS_IN_FLIGHT`] parts are still
    /// uploading, so a slow store slows the mirror rather than filling
    /// memory.
    ///
    /// # Errors
    ///
    /// A part failed to upload.
    pub async fn write(&mut self, data: Bytes) -> Result<(), ClaimError> {
        self.hash.update(&data);
        self.writer.put(data);
        self.writer.wait_for_capacity(PARTS_IN_FLIGHT).await?;
        Ok(())
    }

    /// Complete the upload and name it by its content.
    ///
    /// # Errors
    ///
    /// The upload or the rename failed; the staging object is then left
    /// for the store's lifecycle rule (ADR 0011).
    pub async fn finish(self) -> Result<ClaimCheck, ClaimError> {
        let sha256: [u8; 32] = self.hash.finalize().into();
        self.writer.finish().await?;
        let name = self.store.named(&self.physical, &sha256);
        self.store
            .store
            .rename(&self.staging, &ObjectPath::from(name.as_str()))
            .await?;
        Ok(ClaimCheck {
            url: format!("{}{name}", self.store.base),
            sha256,
        })
    }

    /// Give the upload up, deleting what was written.
    pub async fn abort(self) {
        let _ = self.writer.abort().await;
    }
}

#[cfg(test)]
mod tests {
    use object_store::memory::InMemory;

    use super::*;

    fn ns() -> PhysicalNamespace {
        PhysicalNamespace::parse("t_acme__orders").unwrap()
    }

    #[tokio::test]
    async fn a_body_is_stored_by_content_and_reads_back() {
        let s = ClaimStore::with_store(Arc::new(InMemory::new()), "s3://b/".into(), "cap/");
        let c = s.put(&ns(), Bytes::from_static(b"hello")).await.unwrap();
        let sha = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert_eq!(c.url, format!("s3://b/cap/t_acme__orders/{sha}"));
        assert_eq!(hex(&c.sha256), sha);
        assert_eq!(s.get(&c.url).await.unwrap(), "hello");
        assert!(matches!(
            s.get("gs://x/y").await,
            Err(ClaimError::ForeignUrl)
        ));
        assert!(matches!(
            s.get("s3://b/missing").await,
            Err(ClaimError::Store(_))
        ));
    }

    #[tokio::test]
    async fn the_local_store_writes_files_under_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("claims");
        let s = ClaimStore::new(&ClaimConfig::Local { dir: root.clone() }).unwrap();
        let c = s.put(&ns(), Bytes::from_static(b"x")).await.unwrap();
        let path = c.url.strip_prefix("file://").unwrap();
        assert!(path.starts_with(std::fs::canonicalize(&root).unwrap().to_str().unwrap()));
        assert_eq!(std::fs::read(path).unwrap(), b"x");
        assert_eq!(s.get(&c.url).await.unwrap(), "x");
    }

    #[test]
    fn cloud_stores_build_from_config_without_calling_out() {
        let s3 = ClaimStore::new(&ClaimConfig::S3 {
            bucket: "caps".into(),
            prefix: "p/".into(),
        })
        .unwrap();
        assert_eq!((s3.base.as_str(), s3.prefix.as_str()), ("s3://caps/", "p/"));
        let gcs = ClaimStore::new(&ClaimConfig::Gcs {
            bucket: "caps".into(),
            prefix: String::new(),
        });
        // Without credentials in the environment GCS may refuse to build;
        // either way it names the bucket and never panics.
        if let Ok(g) = gcs {
            assert_eq!(g.base, "gs://caps/");
        }
    }

    #[tokio::test]
    async fn a_streamed_body_is_named_by_content_and_can_be_deleted() {
        let s = ClaimStore::with_store(Arc::new(InMemory::new()), "s3://b/".into(), "cap/");
        let mut up = s.begin(&ns(), "req-1").await.unwrap();
        assert!(format!("{up:?}").contains("partial"));
        for part in [&b"{\"a\":"[..], &b"1}"[..]] {
            up.write(Bytes::copy_from_slice(part)).await.unwrap();
        }
        let claim = up.finish().await.unwrap();
        let want: [u8; 32] = Sha256::digest(b"{\"a\":1}").into();
        assert_eq!(claim.sha256, want);
        assert_eq!(
            claim.url,
            format!("s3://b/cap/t_acme__orders/{}", hex(&want))
        );
        assert_eq!(&s.get(&claim.url).await.unwrap()[..], b"{\"a\":1}");
        s.delete(&claim).await.unwrap();
        assert!(s.get(&claim.url).await.is_err());
        let foreign = ClaimCheck {
            url: "gs://other/x".into(),
            sha256: want,
        };
        assert!(matches!(
            s.delete(&foreign).await,
            Err(ClaimError::ForeignUrl)
        ));
    }
}
