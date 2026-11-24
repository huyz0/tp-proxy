//! Searching captured output for secrets. A scan proves something only if it
//! can fail, so every caller pairs it with a positive control: the same
//! needle found in output known to hold it.

/// `Ok` when no needle occurs in `text`; otherwise an error naming `label`
/// and how many needles occurred, never the needles themselves.
///
/// # Errors
///
/// A needle occurs in `text`, or a needle is empty (it would match anything
/// and nothing, so the scan would mean nothing).
pub fn assert_absent(label: &str, text: &str, needles: &[&str]) -> Result<(), String> {
    if needles.iter().any(|n| n.is_empty()) {
        return Err(format!("{label}: an empty needle proves nothing"));
    }
    let found = needles.iter().filter(|n| text.contains(**n)).count();
    if found == 0 {
        Ok(())
    } else {
        Err(format!(
            "{label}: {found} secret value(s) found in the output"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planted_secret_is_found_and_not_echoed() {
        let err = assert_absent("envoy", "auth: Bearer k-123\n", &["k-123"]).unwrap_err();
        assert_eq!(err, "envoy: 1 secret value(s) found in the output");
        assert!(assert_absent("envoy", "clean\n", &["k-123", "c-9"]).is_ok());
        assert!(assert_absent("x", "a", &[""]).is_err());
    }
}
