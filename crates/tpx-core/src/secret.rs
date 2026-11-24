//! Secrets that cannot be printed. The value is zeroized on drop, formats as
//! `[redacted]`, and is reachable only through `expose()`, which `xtask
//! secrets` keeps out of every formatting macro.
//!
//! Neither type implements `Deref`, `PartialEq`, `Hash` or serde traits, so a
//! secret cannot leak by being compared in a log line, used as a map key, or
//! serialized into a record.

use std::fmt;

use zeroize::Zeroize;

/// What every secret prints as.
pub const REDACTED: &str = "[redacted]";

/// A UTF-8 secret, such as an upstream API key.
#[derive(Clone, Default)]
pub struct SecretString(String);

impl SecretString {
    /// Take ownership of `value`. The caller's copy moves in; nothing is left
    /// behind to zeroize.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// Decode bytes, as the resolver sends an `api_key`. On invalid UTF-8 the
    /// bytes are zeroized before the error returns.
    ///
    /// # Errors
    ///
    /// [`NotUtf8`] if `bytes` is not UTF-8.
    pub fn from_utf8(bytes: Vec<u8>) -> Result<Self, NotUtf8> {
        String::from_utf8(bytes).map(Self).map_err(|e| {
            e.into_bytes().zeroize();
            NotUtf8
        })
    }

    /// The secret itself. Never pass the result to a formatting or logging
    /// macro (`xtask secrets` checks).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// True if the secret has no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// A byte secret, such as a request header value sent to the resolver (it may
/// be the client's bearer token).
#[derive(Clone, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Take ownership of `value`.
    #[must_use]
    pub fn new(value: Vec<u8>) -> Self {
        Self(value)
    }

    /// The secret itself. Never pass the result to a formatting or logging
    /// macro.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    /// Number of bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True if there are no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for SecretBytes {
    fn from(value: Vec<u8>) -> Self {
        Self::new(value)
    }
}

impl From<&[u8]> for SecretBytes {
    fn from(value: &[u8]) -> Self {
        Self::new(value.to_vec())
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// A secret's bytes were not UTF-8. Carries nothing of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("secret is not valid UTF-8")]
pub struct NotUtf8;

#[cfg(test)]
mod tests {
    use super::*;

    // Comparing through a helper keeps `expose()` out of the assertion
    // macros, which `xtask secrets` checks in tests too.
    fn is(s: &SecretString, want: &str) -> bool {
        s.expose() == want
    }

    fn is_bytes(s: &SecretBytes, want: &[u8]) -> bool {
        s.expose() == want
    }

    #[derive(Debug)]
    #[allow(dead_code)]
    struct Holder {
        key: SecretString,
    }

    /// P03-AC6: a `SecretString` formats as `[redacted]` with `{:?}` and `{}`.
    #[test]
    fn p03_ac6_secret_string_formats_as_redacted() {
        let s = SecretString::new("tpuf_live_key".to_owned());
        assert_eq!(format!("{s:?}"), "[redacted]");
        assert_eq!(format!("{s}"), "[redacted]");
        assert_eq!(format!("{s:#?}"), "[redacted]");
        let h = format!("{:?}", Holder { key: s.clone() });
        assert!(!h.contains("tpuf_live_key"), "{h}");
        assert!(is(&s, "tpuf_live_key"));
    }

    #[test]
    fn secret_bytes_format_as_redacted() {
        let b = SecretBytes::from(&b"Bearer client-token"[..]);
        assert_eq!(format!("{b:?}"), REDACTED);
        assert_eq!(format!("{b}"), REDACTED);
        assert!(is_bytes(&b, b"Bearer client-token"));
        assert_eq!(b.len(), 19);
        assert!(!b.is_empty());
        assert!(SecretBytes::default().is_empty());
        assert!(is_bytes(&SecretBytes::from(vec![1, 2]).clone(), &[1, 2]));
    }

    #[test]
    fn from_utf8_accepts_text_and_refuses_the_rest() {
        let s = SecretString::from_utf8(b"key".to_vec()).unwrap();
        assert!(is(&s, "key"));
        assert!(!s.is_empty());
        assert!(SecretString::default().is_empty());
        assert_eq!(SecretString::from_utf8(vec![0xff]).unwrap_err(), NotUtf8);
        assert_eq!(NotUtf8.to_string(), "secret is not valid UTF-8");
        assert!(is(&SecretString::from("k".to_owned()), "k"));
    }
}
