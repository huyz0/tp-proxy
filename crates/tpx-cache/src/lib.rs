//! Fingerprint and grant cache. Pure apart from tokio sync.
//!
//! See `docs/specs/P06-cache/` for the contract and the decisions behind it.

mod cache;
mod fingerprint;
mod flight;
mod refresh;
mod shard;

pub use cache::{Cache, CacheConfig, CachedGrant, Lookup};
pub use fingerprint::{HeaderSource, KeySets, MAX_KEY_SETS, Remembered, fingerprint};
pub use refresh::Refresh;
