//! `Debug` for the generated messages that carry secrets (`build.rs` skips
//! their derived `Debug`). A header value may be a bearer token, a credential
//! an API key, and a KMS key name stays out of logs (rule 7 of `AGENTS.md`),
//! so `{:?}` on any proto message prints none of them.

use std::fmt;

use tpx_core::REDACTED;

use crate::proto::{Credential, Header, Kms, credential::Source};

impl fmt::Debug for Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Header")
            .field("name", &self.name)
            .field("value", &REDACTED)
            .finish()
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // A secret reference is a name, not the secret.
            Self::SecretRef(r) => f.debug_tuple("SecretRef").field(r).finish(),
            Self::ApiKey(_) => f.debug_tuple("ApiKey").field(&REDACTED).finish(),
        }
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("source", &self.source)
            .finish()
    }
}

impl fmt::Debug for Kms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kms")
            .field("provider", &self.provider)
            .field("key_name", &REDACTED)
            .field(
                "encryption_context_keys",
                &self.encryption_context.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::proto;

    #[test]
    fn no_proto_message_prints_a_secret() {
        let req = proto::ResolveRequest {
            headers: vec![proto::Header {
                name: "authorization".to_owned(),
                value: bytes::Bytes::from_static(b"Bearer tok_s3cr3t"),
            }],
            ..proto::ResolveRequest::default()
        };
        let grant = |source| proto::Grant {
            upstream: Some(proto::Credential {
                source: Some(source),
            }),
            kms: Some(proto::Kms {
                provider: proto::KmsProvider::Aws.into(),
                key_name: "arn:aws:kms:key_s3cr3t".to_owned(),
                encryption_context: BTreeMap::from([(
                    "tenant".to_owned(),
                    "ctx_s3cr3t".to_owned(),
                )]),
            }),
            ..proto::Grant::default()
        };
        let key = proto::credential::Source::ApiKey(b"tpuf_s3cr3t".to_vec());
        let by_ref = proto::credential::Source::SecretRef("tpuf-prod".to_owned());
        let texts = [
            format!("{req:?}"),
            format!("{:?}", tonic::Request::new(req.clone())),
            format!("{:?}", grant(key)),
            format!("{:?}", grant(by_ref)),
        ];
        for t in &texts {
            assert!(!t.contains("s3cr3t"), "{t}");
            assert!(t.contains("[redacted]"), "{t}");
        }
        assert!(texts[0].contains("authorization"));
        assert!(texts[3].contains("tpuf-prod") && texts[3].contains("tenant"));
    }
}
