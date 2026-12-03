//! Fingerprint and grant cache. Pure apart from tokio sync.
//!
//! See `docs/specs/P06-cache/` for the contract and the decisions behind it.

mod cache;
mod fingerprint;
mod flight;
mod key_view;
mod keys;
mod negative;
mod refresh;
mod shard;
mod stats;

pub use cache::{Cache, CacheConfig, CachedGrant, Lookup, NEGATIVE_TTL};
pub use fingerprint::{
    HeaderSource, KeySets, MAX_KEY_SETS, Remembered, RouteClass, fingerprint, refusal_fingerprint,
};
pub use refresh::Refresh;
pub use stats::CacheStats;
