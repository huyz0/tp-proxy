//! The turbopuffer key a grant names. An inline `api_key` is used as it
//! is; a `secret_ref` is looked up here, as `credential_files` does for
//! Envoy.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tpx_core::{Credential, SecretString};

/// Keys by `secret_ref`.
pub trait Credentials: Send + Sync {
    /// The key `secret_ref` names, or `None` when there is none.
    fn key(&self, secret_ref: &str) -> Option<SecretString>;
}

/// One file per `secret_ref`, read on every use so a rotated file takes
/// effect, trimmed of surrounding whitespace. A missing, unreadable, non
/// UTF-8 or empty file is no key. The file is small and read
/// synchronously.
#[derive(Debug, Clone, Default)]
pub struct CredentialFiles {
    files: BTreeMap<String, PathBuf>,
}

impl CredentialFiles {
    /// Keys read from `files`.
    #[must_use]
    pub fn new(files: BTreeMap<String, PathBuf>) -> Self {
        Self { files }
    }
}

impl Credentials for CredentialFiles {
    fn key(&self, secret_ref: &str) -> Option<SecretString> {
        let path = self.files.get(secret_ref)?;
        let raw = SecretString::from_utf8(std::fs::read(path).ok()?).ok()?;
        let trimmed = raw.expose().trim();
        (!trimmed.is_empty()).then(|| SecretString::new(trimmed.to_owned()))
    }
}

/// The key for `credential`.
pub fn key_for(credential: &Credential, keys: &dyn Credentials) -> Option<SecretString> {
    match credential {
        Credential::ApiKey(k) if !k.is_empty() => Some(k.clone()),
        Credential::ApiKey(_) => None,
        Credential::SecretRef(name) => keys.key(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(k: Option<SecretString>, want: &str) -> bool {
        k.is_some_and(|k| k.expose() == want)
    }

    #[test]
    fn files_are_read_on_use_and_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        std::fs::write(&path, "tpuf-one\n").unwrap();
        std::fs::write(dir.path().join("blank"), " \n").unwrap();
        std::fs::write(dir.path().join("bin"), [0xff, 0xfe]).unwrap();
        let files = CredentialFiles::new(BTreeMap::from([
            ("k".to_owned(), path.clone()),
            ("blank".to_owned(), dir.path().join("blank")),
            ("bin".to_owned(), dir.path().join("bin")),
            ("gone".to_owned(), dir.path().join("gone")),
        ]));
        assert!(holds(files.key("k"), "tpuf-one"));
        std::fs::write(&path, "tpuf-two").unwrap();
        assert!(holds(files.key("k"), "tpuf-two"), "rotated");
        for none in ["blank", "bin", "gone", "unknown"] {
            assert!(files.key(none).is_none(), "{none}");
        }
        let inline = Credential::ApiKey(SecretString::new("tpuf-inline".to_owned()));
        assert!(holds(key_for(&inline, &files), "tpuf-inline"));
        let empty = Credential::ApiKey(SecretString::new(String::new()));
        assert!(key_for(&empty, &files).is_none());
        let named = Credential::SecretRef("k".to_owned());
        assert!(holds(key_for(&named, &files), "tpuf-two"));
    }
}
