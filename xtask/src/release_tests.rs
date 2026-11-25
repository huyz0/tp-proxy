use super::*;

fn names(v: &str, arch: &str) -> Vec<String> {
    artifacts(v, arch).into_iter().map(|a| a.name).collect()
}

fn sums_for(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("{}  {n}\n", "ab".repeat(32)))
        .collect()
}

/// P12-AC6: the dry run's pure half. The artifacts are the module named
/// for its Envoy and the four binaries; `SHA256SUMS` must list each once
/// with a real digest; and only the module's own answer counts as loaded.
/// The tag-triggered workflow runs the same `xtask release` per
/// architecture.
#[test]
fn p12_ac6_the_dry_run_checks_artifacts_checksums_and_the_module_loading() {
    for arch in ["x86_64", "aarch64"] {
        let n = names("0.1.0", arch);
        assert_eq!(
            n[0],
            format!("libtpx_module-0.1.0-linux-{arch}-envoy-v1.37.0.so")
        );
        for bin in BINARIES {
            assert!(n.contains(&format!("{bin}-0.1.0-linux-{arch}")), "{n:?}");
        }
        assert_eq!(n.len(), 1 + BINARIES.len());
    }
    let a = artifacts("0.1.0", "aarch64");
    assert_eq!(
        a[1].source,
        Source::File("target/aarch64-unknown-linux-musl/release/tpx-extproc".into())
    );

    let n = names("0.1.0", "x86_64");
    let good = sums_for(&n);
    check_sums(&good, &n).unwrap();
    let missing = sums_for(&n[1..]);
    assert!(
        check_sums(&missing, &n)
            .unwrap_err()
            .contains("does not list")
    );
    let twice = format!("{good}{}", sums_for(&n[..1]));
    assert!(check_sums(&twice, &n).unwrap_err().contains("twice"));
    let stranger = format!("{good}{}", sums_for(&["evil.so".to_owned()]));
    assert!(
        check_sums(&stranger, &n)
            .unwrap_err()
            .contains("not an artifact")
    );
    let short = good.replacen(&"ab".repeat(32), "abcd", 1);
    assert!(check_sums(&short, &n).unwrap_err().contains("not SHA-256"));
    assert!(check_sums("nonsense\n", &n).unwrap_err().contains("is not"));

    judge_load(503, r#"{"error":"resolver_unavailable: ..."}"#).unwrap();
    assert!(judge_load(200, "no module").is_err());
    assert!(judge_load(503, "upstream connect error").is_err());
    let yaml = load_bootstrap();
    assert!(yaml.contains("dynamic_module_config: { name: tpx_module }"));
    assert!(yaml.contains("inline_string: no module"));
}

#[test]
fn versions_are_parsed_from_the_flag_or_the_tag() {
    assert_eq!(parse(&["--dry-run"]).unwrap(), DRY_RUN_VERSION);
    assert_eq!(parse(&["--version", "v0.1.0"]).unwrap(), "0.1.0");
    assert_eq!(parse(&["--version", "1.2.3-rc.1"]).unwrap(), "1.2.3-rc.1");
    for bad in ["0.1", "0.1.x", "0.1.0-", "0..1", "0.1.0-a/b"] {
        assert!(parse(&["--version", bad]).is_err(), "{bad}");
    }
    assert!(parse(&[]).unwrap_err().contains("usage"));
}

#[test]
fn curl_output_splits_into_body_and_status() {
    assert_eq!(split_status("hello\n503"), Some((503, "hello")));
    assert_eq!(split_status("a\nb\n200"), Some((200, "a\nb")));
    assert_eq!(split_status("no status"), None);
    assert_eq!(split_status("x\nabc"), None);
}

#[test]
fn a_workspace_file_is_collected_under_its_release_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("built"), b"elf").unwrap();
    let dist = dir.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    let a = Artifact {
        name: "tpx-x-0.1.0-linux-x86_64".into(),
        source: Source::File("built".into()),
    };
    collect(dir.path(), &dist, &a).unwrap();
    assert_eq!(std::fs::read(dist.join(&a.name)).unwrap(), b"elf");
    let missing = Artifact {
        name: "n".into(),
        source: Source::File("absent".into()),
    };
    assert!(
        collect(dir.path(), &dist, &missing)
            .unwrap_err()
            .contains("absent")
    );
    assert!(run(dir.path(), &["--bogus"]).unwrap_err().contains("usage"));
}
