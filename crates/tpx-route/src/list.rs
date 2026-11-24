//! Scope `GET /v1/namespaces` to one tenant by forcing its `prefix`.
//!
//! The upstream query carries exactly one `prefix` parameter: the tenant's
//! prefix followed by the client's raw value, if any. The tenant prefix is
//! made only of unreserved characters, so however the client's part decodes,
//! the decoded upstream prefix starts with the tenant prefix.

use tpx_core::ListPrefix;

use crate::classify::split_query;

const LIST_PATH: &str = "/v1/namespaces";

/// The value of one ASCII hex digit. Exactly `[0-9A-Fa-f]`, unlike
/// `from_str_radix`, which also takes a sign.
fn hex(b: Option<&u8>) -> Option<u8> {
    match *b? {
        d @ b'0'..=b'9' => Some(d - b'0'),
        d @ b'a'..=b'f' => Some(d - b'a' + 10),
        d @ b'A'..=b'F' => Some(d - b'A' + 10),
        _ => None,
    }
}

/// `true` if the `application/x-www-form-urlencoded` key `raw` decodes to
/// `prefix`. Compared while decoding, without allocating, so `pr%65fix` and
/// `prefi%78` are recognised.
fn is_prefix_key(raw: &str) -> bool {
    let mut want = b"prefix".iter();
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let byte = match b[i] {
            b'%' => match (hex(b.get(i + 1)), hex(b.get(i + 2))) {
                (Some(hi), Some(lo)) => {
                    i += 2;
                    (hi << 4) | lo
                }
                _ => b'%',
            },
            b'+' => b' ',
            other => other,
        };
        if want.next() != Some(&byte) {
            return false;
        }
        i += 1;
    }
    want.next().is_none()
}

/// The parameters of `query` (`&` and `;` both separate) that are not a
/// `prefix`, and the first client `prefix` value.
fn pairs(query: &str) -> (impl Iterator<Item = &str>, Option<&str>) {
    let all = query.split(['&', ';']).filter(|p| !p.is_empty());
    let client = all
        .clone()
        .find(|p| is_prefix_key(key(p)))
        .map(|p| p.split_once('=').map_or("", |(_, v)| v));
    (all.filter(|p| !is_prefix_key(key(p))), client)
}

/// The name part of `name=value`.
fn key(pair: &str) -> &str {
    pair.split_once('=').map_or(pair, |(k, _)| k)
}

/// Write `prefix=<tenant><client value>` and then every other parameter, in
/// order, joined by `&`.
fn write_scoped(out: &mut String, query: &str, prefix: &ListPrefix) {
    let (rest, client) = pairs(query);
    out.push_str("prefix=");
    out.push_str(prefix.as_str());
    out.push_str(client.unwrap_or_default());
    for pair in rest {
        out.push('&');
        out.push_str(pair);
    }
}

/// The upstream query for a list request: `prefix=<tenant><client value>`
/// first, then every other parameter in order. Both `&` and `;` separate
/// parameters, and the result joins them with `&`.
#[must_use]
pub fn scope_list_query(query: Option<&str>, prefix: &ListPrefix) -> String {
    let query = query.unwrap_or_default();
    let mut out = String::with_capacity(8 + prefix.as_str().len() + query.len());
    write_scoped(&mut out, query, prefix);
    out
}

/// The upstream `:path` for a list request, or `None` if `path` is not the
/// list path. One allocation.
#[must_use]
pub fn rewrite_list_path(path: &str, prefix: &ListPrefix) -> Option<String> {
    let (p, query) = split_query(path);
    if p != LIST_PATH {
        return None;
    }
    let query = query.unwrap_or_default();
    let mut out = String::with_capacity(LIST_PATH.len() + 9 + prefix.as_str().len() + query.len());
    out.push_str(LIST_PATH);
    out.push('?');
    write_scoped(&mut out, query, prefix);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn tenant() -> ListPrefix {
        ListPrefix::parse("t_acme__").unwrap()
    }

    /// Decode a form-urlencoded component, for the assertions.
    fn decode(s: &str) -> Vec<u8> {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'%' if i + 2 < b.len() + 1
                    && b.get(i + 1..i + 3).is_some_and(|h| {
                        std::str::from_utf8(h).is_ok_and(|h| u8::from_str_radix(h, 16).is_ok())
                    }) =>
                {
                    let h = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
                    out.push(u8::from_str_radix(h, 16).unwrap());
                    i += 3;
                    continue;
                }
                b'+' => out.push(b' '),
                c => out.push(c),
            }
            i += 1;
        }
        out
    }

    #[test]
    fn p03_ac4_client_prefix_is_appended_to_the_tenant_prefix() {
        assert_eq!(
            scope_list_query(Some("prefix=foo"), &tenant()),
            "prefix=t_acme__foo"
        );
        assert_eq!(
            rewrite_list_path("/v1/namespaces?page_size=10&prefix=foo&cursor=c", &tenant())
                .as_deref(),
            Some("/v1/namespaces?prefix=t_acme__foo&page_size=10&cursor=c")
        );
    }

    #[test]
    fn an_encoded_prefix_key_is_recognised_as_the_prefix() {
        for q in ["pr%65fix=foo", "%70%72%65%66%69%78=foo", "prefi%78=foo"] {
            assert_eq!(
                scope_list_query(Some(q), &tenant()),
                "prefix=t_acme__foo",
                "{q}"
            );
        }
        // Not the key `prefix`: kept as ordinary parameters. `%32` is `2`,
        // which a digit decoded off by 0x30 would read as `r`.
        for q in ["pr%6Afix=foo", "p%32efix=foo"] {
            assert_eq!(
                scope_list_query(Some(q), &tenant()),
                format!("prefix=t_acme__&{q}"),
                "{q}"
            );
        }
    }

    #[test]
    fn no_client_prefix_still_scopes() {
        assert_eq!(scope_list_query(None, &tenant()), "prefix=t_acme__");
        assert_eq!(scope_list_query(Some(""), &tenant()), "prefix=t_acme__");
        assert_eq!(
            rewrite_list_path("/v1/namespaces", &tenant()).as_deref(),
            Some("/v1/namespaces?prefix=t_acme__")
        );
        assert_eq!(
            scope_list_query(Some("cursor=abc&&page_size=5"), &tenant()),
            "prefix=t_acme__&cursor=abc&page_size=5"
        );
    }

    /// The `prefix` parameters of `query` by an oracle independent of
    /// `is_prefix_key`: decode each name, then compare.
    fn decoded_prefixes(query: &str) -> Vec<&str> {
        query
            .split(['&', ';'])
            .filter(|p| decode(p.split('=').next().unwrap_or_default()) == b"prefix")
            .collect()
    }

    #[test]
    fn smuggled_prefixes_are_folded_into_one() {
        for (q, want) in [
            ("pr%65fix=x", "prefix=t_acme__x"),
            ("prefi%78=x", "prefix=t_acme__x"),
            ("%70%72%65%66%69%78=x&a=1", "prefix=t_acme__x&a=1"),
            ("PREFIX=y&prefix=x", "prefix=t_acme__x&PREFIX=y"),
            ("prefix=x&prefix=y", "prefix=t_acme__x"),
            ("prefix=x;prefix=t_other__", "prefix=t_acme__x"),
            ("a=1;pr%65fix=t_other__", "prefix=t_acme__t_other__&a=1"),
        ] {
            let out = scope_list_query(Some(q), &tenant());
            assert_eq!(out, want, "{q}");
            let prefixes = decoded_prefixes(&out);
            assert_eq!(prefixes.len(), 1, "{q} -> {out}");
        }
        assert_eq!(
            scope_list_query(Some("prefix"), &tenant()),
            "prefix=t_acme__"
        );
        assert!(is_prefix_key("prefix"));
        assert!(!is_prefix_key("prefixx"));
        assert!(!is_prefix_key("prefi"));
        assert!(!is_prefix_key("pre%"));
        assert!(!is_prefix_key("pre%zzfix"));
        assert!(!is_prefix_key("pre+fix"));
        assert!(is_prefix_key("pr%65fix") && is_prefix_key("PR%65fix".to_lowercase().as_str()));
        assert!(!is_prefix_key("pr%+5fix"));
        assert!(is_prefix_key("%70refix") && is_prefix_key("%70REFIX".to_lowercase().as_str()));
    }

    #[test]
    fn non_list_paths_are_refused() {
        assert_eq!(rewrite_list_path("/v1/namespaces/", &tenant()), None);
        assert_eq!(rewrite_list_path("/v2/namespaces", &tenant()), None);
    }

    proptest! {
        #[test]
        fn exactly_one_prefix_and_it_starts_with_the_tenant(q in "[a-z%0-9=&;+._-]{0,40}") {
            let out = scope_list_query(Some(&q), &tenant());
            let prefixes = decoded_prefixes(&out);
            prop_assert_eq!(prefixes.len(), 1);
            let value = prefixes[0].split_once('=').map_or("", |(_, v)| v);
            prop_assert!(decode(value).starts_with(b"t_acme__"));
        }
    }
}
