//! Operator `pass_through` rules: requests outside the route table that are
//! forwarded with their path unchanged instead of answered 404 (ADR 0030).
//!
//! A rule is a method and a path pattern: an exact path such as
//! `/v1/billing`, or a prefix ending in `/*` such as `/v1/billing/*`, which
//! matches one or more further segments. Neither a pattern nor a request
//! path may name a namespace: any path whose first or second segment is
//! `namespaces` goes through the route table or nowhere. Matching runs only
//! after [`classify`](crate::classify) said no, so it costs a routed request
//! nothing.

/// One rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    method: Box<str>,
    /// The exact path, or for a prefix rule the path up to and including
    /// the `/` before the `*`.
    path: Box<str>,
    prefix: bool,
}

/// The rules, checked once at config load.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassThrough {
    rules: Box<[Rule]>,
}

/// Why a rule was refused at config load.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// The method is not an uppercase HTTP token.
    #[error("pass_through method `{0}` is not an uppercase HTTP method")]
    Method(String),
    /// The path is not one this rule syntax can hold.
    #[error(
        "pass_through path `{0}` must start with `/`, hold only segments of `A-Za-z0-9._~-` that are not `.` or `..`, and use `*` only as the whole last segment"
    )]
    Path(String),
    /// The path names a namespace.
    #[error("pass_through path `{0}` names a namespace path, which only the route table serves")]
    Namespace(String),
}

/// True when the first or second segment of `path` is `namespaces`, in any
/// case: `/v1/namespaces...`, `/v9/Namespaces...`, `/namespaces...`.
fn is_namespace_path(path: &str) -> bool {
    let mut segs = path.strip_prefix('/').unwrap_or(path).split('/');
    let ns = |s: Option<&str>| s.is_some_and(|s| s.eq_ignore_ascii_case("namespaces"));
    ns(segs.next()) || ns(segs.next())
}

/// A segment a matched path may hold: unreserved characters only
/// (`A-Za-z0-9._~-`), not `.` or `..`. Anything an upstream might decode or
/// split on (`%`, `;`, a backslash, `:`) never matches.
fn plain_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

impl PassThrough {
    /// Check and hold `rules`, each a `(method, pattern)`. An empty list
    /// refuses everything, which is the default.
    ///
    /// # Errors
    ///
    /// [`PatternError`] for the first rule that is not well formed or that
    /// names a namespace path.
    pub fn new<'a>(
        rules: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, PatternError> {
        let mut out = Vec::new();
        for (method, pattern) in rules {
            if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(PatternError::Method(method.to_owned()));
            }
            let bad = || PatternError::Path(pattern.to_owned());
            let body = pattern.strip_prefix('/').ok_or_else(bad)?;
            let (body, prefix) = match body.strip_suffix("/*") {
                Some(b) => (b, true),
                None if body == "*" => ("", true),
                None => (body, false),
            };
            if !body.is_empty()
                && !body
                    .split('/')
                    .all(|s| plain_segment(s) && !s.contains('*'))
            {
                return Err(bad());
            }
            if body.is_empty() && !prefix {
                return Err(bad());
            }
            if is_namespace_path(pattern) {
                return Err(PatternError::Namespace(pattern.to_owned()));
            }
            let path = match (prefix, body.is_empty()) {
                (true, true) => "/".to_owned(),
                (true, false) => format!("/{body}/"),
                (false, _) => format!("/{body}"),
            };
            out.push(Rule {
                method: method.into(),
                path: path.into(),
                prefix,
            });
        }
        Ok(Self { rules: out.into() })
    }

    /// No rules: every request outside the table is refused.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether some rule forwards `method` and `path` (the HTTP/2 `:path`,
    /// query string included, which is ignored). A path that would need
    /// decoding or normalising, or that names a namespace, never matches.
    #[must_use]
    pub fn matches(&self, method: &str, path: &str) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let path = match memchr::memchr2(b'?', b'#', path.as_bytes()) {
            Some(i) if path.as_bytes()[i] == b'#' => return false,
            Some(i) => &path[..i],
            None => path,
        };
        let Some(body) = path.strip_prefix('/') else {
            return false;
        };
        if !body.split('/').all(plain_segment) || is_namespace_path(path) {
            return false;
        }
        self.rules.iter().any(|r| {
            *r.method == *method
                && if r.prefix {
                    path.len() > r.path.len() && path.starts_with(&*r.path)
                } else {
                    *r.path == *path
                }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rules: &[(&str, &str)]) -> PassThrough {
        PassThrough::new(rules.iter().copied()).unwrap()
    }

    #[test]
    fn empty_rules_match_nothing() {
        let t = PassThrough::default();
        assert!(t.is_empty());
        assert!(!t.matches("GET", "/v1/billing"));
        assert!(PassThrough::new([]).unwrap().is_empty());
    }

    #[test]
    fn an_exact_rule_matches_its_method_and_path_only() {
        let t = table(&[("GET", "/v1/billing")]);
        assert!(!t.is_empty());
        assert!(t.matches("GET", "/v1/billing"));
        assert!(t.matches("GET", "/v1/billing?month=11"));
        for (m, p) in [
            ("POST", "/v1/billing"),
            ("get", "/v1/billing"),
            ("GET", "/v1/billing/"),
            ("GET", "/v1/billing/x"),
            ("GET", "/v1/billingx"),
            ("GET", "/v1/Billing"),
            ("GET", "/v1"),
        ] {
            assert!(!t.matches(m, p), "{m} {p}");
        }
    }

    #[test]
    fn a_prefix_rule_needs_at_least_one_more_segment() {
        let t = table(&[("GET", "/v1/keys/*")]);
        assert!(t.matches("GET", "/v1/keys/k1"));
        assert!(t.matches("GET", "/v1/keys/k1/usage?x"));
        assert!(!t.matches("GET", "/v1/keys"));
        assert!(!t.matches("GET", "/v1/keys/"));
        assert!(!t.matches("GET", "/v1/keysx/a"));
        let all = table(&[("GET", "/*")]);
        assert!(all.matches("GET", "/health"));
        assert!(!all.matches("GET", "/"));
    }

    #[test]
    fn a_namespace_path_never_matches_even_a_catch_all() {
        let t = table(&[("GET", "/*"), ("POST", "/*"), ("HEAD", "/*")]);
        for (m, p) in [
            ("GET", "/v1/namespaces"),
            ("GET", "/v1/namespaces/orders"),
            ("HEAD", "/v1/namespaces/orders"),
            ("POST", "/v1/namespaces/orders/query"),
            ("POST", "/v3/namespaces/orders/query"),
            ("GET", "/namespaces/orders"),
            ("GET", "/v1/Namespaces/orders"),
            ("GET", "/V1/NAMESPACES"),
            ("GET", "/v1/namespaces;x/orders"),
            ("GET", "/v1\\namespaces\\orders"),
        ] {
            assert!(!t.matches(m, p), "{m} {p}");
        }
        assert!(t.matches("GET", "/v1/namespacesx"));
    }

    #[test]
    fn a_path_that_needs_decoding_or_normalising_never_matches() {
        let t = table(&[("GET", "/*")]);
        for p in [
            "",
            "v1/x",
            "//v1/x",
            "/v1//x",
            "/v1/x/",
            "/v1/./x",
            "/v1/../namespaces/orders",
            "/v1/%6eamespaces/orders",
            "/v1/a;b",
            "/v1/a@b",
            "/v1/x#y",
        ] {
            assert!(!t.matches("GET", p), "{p}");
        }
    }

    #[test]
    fn a_rule_naming_a_namespace_path_is_refused() {
        for p in [
            "/v1/namespaces",
            "/v1/namespaces/*",
            "/v2/namespaces/orders/export",
            "/v9/namespaces",
            "/namespaces/*",
            "/v1/Namespaces",
        ] {
            assert_eq!(
                PassThrough::new([("GET", p)]),
                Err(PatternError::Namespace(p.to_owned())),
                "{p}"
            );
        }
    }

    #[test]
    fn a_malformed_rule_is_refused() {
        for p in [
            "", "/", "v1/x", "/v1//x", "/v1/x/", "/v1/*/x", "/v1/x*", "/v1/./x", "/v1/../x",
            "/v1/%2e", "/v1/x?y", "/v1/x#y", "/**", "/v1/a;b", "/v1/a:b",
        ] {
            assert!(
                matches!(PassThrough::new([("GET", p)]), Err(PatternError::Path(_))),
                "{p}"
            );
        }
        for m in ["", "get", "G E", "GET\n"] {
            assert!(
                matches!(
                    PassThrough::new([(m, "/v1/x")]),
                    Err(PatternError::Method(_))
                ),
                "{m:?}"
            );
        }
    }

    proptest::proptest! {
        /// `namespaces`, in any case, as the first or second segment never
        /// matches a catch-all, whatever follows it.
        #[test]
        fn no_namespace_segment_ever_matches_a_catch_all(
            version in "[A-Za-z0-9._~-]{1,4}",
            upper in proptest::collection::vec(proptest::bool::ANY, 10),
            rest in "[ -~]{0,30}",
        ) {
            let word: String = "namespaces"
                .chars()
                .zip(&upper)
                .map(|(c, u)| if *u { c.to_ascii_uppercase() } else { c })
                .collect();
            let t = table(&[("GET", "/*"), ("POST", "/*")]);
            for p in [
                format!("/{word}"),
                format!("/{word}/{rest}"),
                format!("/{version}/{word}"),
                format!("/{version}/{word}/{rest}"),
            ] {
                proptest::prop_assert!(!t.matches("GET", &p), "{}", p);
                proptest::prop_assert!(!t.matches("POST", &p), "{}", p);
            }
        }
    }

    #[test]
    fn errors_name_the_rule() {
        let e = PassThrough::new([("GET", "/v1/namespaces")]).unwrap_err();
        assert!(e.to_string().contains("/v1/namespaces"));
        let e = PassThrough::new([("get", "/v1/x")]).unwrap_err();
        assert!(e.to_string().contains("`get`"));
        let e = PassThrough::new([("GET", "/v1//x")]).unwrap_err();
        assert!(e.to_string().contains("/v1//x"));
    }
}
