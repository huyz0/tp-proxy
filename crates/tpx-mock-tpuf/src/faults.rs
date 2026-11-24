//! Faults chosen by namespace prefix, so a test picks its failure by naming
//! the namespace and needs no control channel.

use std::time::Duration;

/// What a namespace prefix asks the mock to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// `fault-429-*` or `fault-503-*` (any `fault-<status>-*`): answer with
    /// that status and turbopuffer's error body.
    Status(u16),
    /// `slow-<ms>-*`: wait, then answer normally.
    Slow(Duration),
    /// `reset-*`: close the connection without a response.
    Reset,
}

/// The fault `namespace` asks for, if any. A malformed prefix such as
/// `fault-abc-x` or `fault-99-x` is no fault: the name is used as given.
#[must_use]
pub fn of(namespace: &str) -> Option<Fault> {
    if namespace.starts_with("reset-") {
        return Some(Fault::Reset);
    }
    if let Some(rest) = namespace.strip_prefix("fault-") {
        let code: u16 = rest.split_once('-')?.0.parse().ok()?;
        return (400..600).contains(&code).then_some(Fault::Status(code));
    }
    let rest = namespace.strip_prefix("slow-")?;
    let ms: u64 = rest.split_once('-')?.0.parse().ok()?;
    Some(Fault::Slow(Duration::from_millis(ms)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_map_to_faults() {
        assert_eq!(of("fault-429-x"), Some(Fault::Status(429)));
        assert_eq!(of("fault-503-orders"), Some(Fault::Status(503)));
        assert_eq!(
            of("slow-250-x"),
            Some(Fault::Slow(Duration::from_millis(250)))
        );
        assert_eq!(of("reset-x"), Some(Fault::Reset));
    }

    #[test]
    fn ordinary_and_malformed_names_are_no_fault() {
        for ns in [
            "orders",
            "fault-abc-x",
            "fault-99-x",
            "fault-429",
            "slow-x-y",
            "slow-5",
        ] {
            assert_eq!(of(ns), None, "{ns}");
        }
    }
}
