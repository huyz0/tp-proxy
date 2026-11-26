use super::*;
use crate::proc::testutil::write;

#[test]
fn module_image_builds_the_module_crate_from_the_repo_root() {
    let args = build_args(find("module").unwrap());
    assert_eq!(
        args,
        [
            "build",
            "-f",
            "deploy/docker/module.Dockerfile",
            "--build-arg",
            "CRATE=crates/tpx-module",
            "--build-arg",
            "LIB=tpx_module",
            "-t",
            "tpx-module:dev",
            "."
        ]
    );
    assert!(build_args(find("probe").unwrap()).contains(&"LIB=tpx_p01_probe".to_string()));
}

#[test]
fn unknown_images_fail_naming_every_valid_one() {
    let err = find("nope").unwrap_err();
    assert!(
        err.contains("module, probe, minifugu, mock-tpuf, mock-resolver, extproc, bridge, replay"),
        "{err}"
    );
}

#[test]
fn minifugu_builds_from_its_dockerfile_with_no_host_steps() {
    let steps = service_steps(&SERVICES[0], &[]);
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].args,
        [
            "build",
            "-f",
            "deploy/docker/minifugu.Dockerfile",
            "-t",
            "tpx-minifugu:0.2.2",
            "deploy/docker"
        ]
    );
}

#[test]
fn mock_image_is_a_host_built_static_binary_alone_in_its_context() {
    let steps = service_steps(&SERVICES[1], &[]);
    let bins: Vec<_> = steps.iter().map(|s| s.bin).collect();
    assert_eq!(bins, ["rustup", "cargo", "mkdir", "cp", "docker"]);
    assert!(steps[1].args.contains(&musl_target()));
    assert_eq!(steps[3].args[1], "target/images/mock-tpuf/tpx-mock-tpuf");
    assert_eq!(steps[4].args.last().unwrap(), "target/images/mock-tpuf");
    assert!(steps[4].args.contains(&"tpx-mock-tpuf:dev".to_string()));
}

#[test]
fn the_bridge_builds_with_musl_gcc_for_librdkafka() {
    let bridge = SERVICES.iter().find(|s| s.name == "bridge").unwrap();
    let steps = service_steps(bridge, &[]);
    let target = musl_target();
    assert_eq!(
        steps[1].envs,
        [
            ("CC".to_owned(), "musl-gcc".to_owned()),
            (cc_var(&target), "musl-gcc".to_owned())
        ]
    );
    assert_eq!(
        cc_var("x86_64-unknown-linux-musl"),
        "CC_x86_64_unknown_linux_musl"
    );
    assert!(steps[4].args.contains(&"tpx-bridge:dev".to_string()));
    let mock = service_steps(&SERVICES[1], &[]);
    assert!(mock.iter().all(|s| s.envs.is_empty()));
}

#[test]
fn proxy_flags_appear_only_with_a_ca_cert() {
    assert!(proxy_flags(&|_| None).is_empty());
    let env = |k: &str| match k {
        "TPX_BUILD_CA_CERT" => Some("/ca.crt".to_owned()),
        "https_proxy" => Some("http://p:1".to_owned()),
        _ => None,
    };
    let flags = proxy_flags(&env);
    assert_eq!(
        flags,
        [
            "--network",
            "host",
            "--build-arg",
            "HTTPS_PROXY=http://p:1",
            "--build-arg",
            "https_proxy=http://p:1",
            "--secret",
            "id=cacert,src=/ca.crt"
        ]
    );
    let steps = service_steps(&SERVICES[0], &flags);
    assert_eq!(steps[0].args[3..5], ["--network", "host"]);
}

#[test]
fn every_service_dockerfile_exists() {
    let root = crate::proc::workspace_root();
    for s in SERVICES {
        assert!(root.join(s.dockerfile).is_file(), "{}", s.dockerfile);
    }
}

#[test]
fn every_image_names_a_real_crate_and_the_dockerfile_exists() {
    let root = crate::proc::workspace_root();
    assert!(root.join(DOCKERFILE).is_file());
    for i in IMAGES {
        assert!(
            root.join(i.crate_dir).join("Cargo.toml").is_file(),
            "{}",
            i.crate_dir
        );
    }
}

#[test]
fn build_refuses_a_missing_crate_before_calling_docker() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "README.md", "x");
    assert!(
        build(dir.path(), "module")
            .unwrap_err()
            .contains("Cargo.toml is missing")
    );
    assert!(build(dir.path(), "nope").is_err());
}

#[test]
fn the_replayer_builds_like_the_bridge() {
    let replay = SERVICES.iter().find(|s| s.name == "replay").unwrap();
    let steps = service_steps(replay, &[]);
    assert_eq!(steps[1].envs[0], ("CC".to_owned(), "musl-gcc".to_owned()));
    assert!(steps[1].args.contains(&"tpx-replay".to_string()));
    assert!(steps[4].args.contains(&"tpx-replay:dev".to_string()));
    assert!(
        steps[4]
            .args
            .contains(&"deploy/docker/replay.Dockerfile".to_string())
    );
}

/// P18-AC8: the ext_proc image links mimalloc's C, so its build is
/// refused up front without `musl-gcc` rather than failing late in cc-rs.
#[test]
fn p18_ac8_the_extproc_image_says_it_links_c() {
    let extproc = SERVICES.iter().find(|s| s.name == "extproc").unwrap();
    assert!(extproc.links_c);
    let steps = service_steps(extproc, &[]);
    assert!(
        steps
            .iter()
            .any(|s| s.envs.iter().any(|(k, v)| k == "CC" && v == "musl-gcc"))
    );
}
