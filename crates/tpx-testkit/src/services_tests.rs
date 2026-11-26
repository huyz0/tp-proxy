use super::*;

#[test]
fn mock_and_minifugu_use_the_images_xtask_builds() {
    let m = mock_tpuf().with_env("MOCK_LATENCY_MS", "5");
    assert_eq!((m.image.as_str(), m.tag.as_str()), ("tpx-mock-tpuf", "dev"));
    assert_eq!(m.host_on("net"), "net-mock");
    assert_eq!(m.env, [("MOCK_LATENCY_MS".to_owned(), "5".to_owned())]);
    let f = minifugu().with_alias("strict");
    assert_eq!(
        (f.image.as_str(), f.tag.as_str()),
        ("tpx-minifugu", "0.2.2")
    );
    assert_eq!(f.host_on("net"), "net-strict");
    assert!(f.ready_bearer && !m.ready_bearer);
    assert_eq!(m.ready_target(), (8080, "/_mock/health"));
    assert_eq!(redpanda().ready_target(), (9644, "/v1/status/ready"));
}

#[test]
fn envoy_is_stock_unless_a_module_image_is_given() {
    let e = envoy("static_resources: {}", 10000, None);
    assert_eq!((e.image.as_str(), e.tag.as_str()), (STOCK_ENVOY, "v1.37.0"));
    assert_eq!(e.files[0].0, ENVOY_BOOTSTRAP_PATH);
    assert_eq!(e.files[0].1, b"static_resources: {}");
    assert_eq!(e.ready, Ready::HttpOn(ENVOY_ADMIN_PORT, "/ready"));
    let m = envoy("x", 10000, Some("tpx-module:dev"));
    assert_eq!((m.image.as_str(), m.tag.as_str()), ("tpx-module", "dev"));
    let untagged = envoy("x", 10000, Some("tpx-module"));
    assert_eq!(
        (untagged.image.as_str(), untagged.tag.as_str()),
        ("tpx-module", "dev"),
        "a module image never silently falls back to stock Envoy"
    );
}

#[test]
fn the_module_envoy_shares_the_resolver_volume_on_one_worker() {
    let r = mock_resolver();
    assert_eq!(r.volumes, [("run".to_owned(), "/run/tpx".to_owned())]);
    assert_eq!(r.ready_target(), (9901, "/_mock/calls"));
    let e = module_envoy("x", 10000, "tpx-module:dev").with_file("/k", b"v");
    assert_eq!(e.volumes, r.volumes);
    assert!(
        !e.env.iter().any(|(k, _)| k == "ENVOY_UID"),
        "P17-AC4: Envoy runs as the image's uid 101, as the guide runs it"
    );
    assert_eq!(e.cmd, ["-c", ENVOY_BOOTSTRAP_PATH, "--concurrency", "1"]);
    assert_eq!(e.files.last().unwrap().0, "/k");
    assert!(RESOLVER_SOCKET.starts_with(RESOLVER_DIR));
}

#[test]
fn the_extproc_stack_shares_the_volume_and_reads_its_config() {
    let x = extproc(r#"{"decision_header":true}"#);
    assert_eq!((x.image.as_str(), x.tag.as_str()), ("tpx-extproc", "dev"));
    assert_eq!(x.ready_target(), (EXTPROC_METRICS_PORT, "/metrics"));
    assert_eq!(x.volumes, mock_resolver().volumes);
    assert_eq!(
        x.files[0],
        (
            EXTPROC_CONFIG.to_owned(),
            br#"{"decision_header":true}"#.to_vec()
        )
    );
    assert!(x.cmd.windows(2).any(|w| w == ["--socket", EXTPROC_SOCKET]));
    assert!(EXTPROC_SOCKET.starts_with(RESOLVER_DIR));
    let e = extproc_envoy("x", 10000);
    assert_eq!((e.image.as_str(), e.tag.as_str()), (STOCK_ENVOY, "v1.37.0"));
    assert_eq!(e.volumes, x.volumes);
    assert_eq!(e.cmd, ["-c", ENVOY_BOOTSTRAP_PATH, "--concurrency", "1"]);
}

#[test]
fn redpanda_advertises_its_network_alias() {
    let r = redpanda();
    assert!(
        r.cmd_on("n1")
            .contains(&"internal://n1-redpanda:9092".to_owned())
    );
    assert_eq!(r.extra_ports, [9644]);
    assert!(r.ready_within > Duration::from_secs(30));
}

#[test]
fn the_bridge_reads_its_config_and_keeps_its_spool_in_a_volume() {
    let b = bridge("{}");
    assert_eq!((b.image.as_str(), b.port), ("tpx-bridge", 9090));
    assert_eq!(b.cmd, ["--config", BRIDGE_CONFIG_PATH]);
    // Envoy is another container, so the bridge listens on the network.
    let want = br#"{"mirror_listen":"0.0.0.0:9090"}"#.to_vec();
    assert_eq!(b.files, [(BRIDGE_CONFIG_PATH.to_owned(), want)]);
    let set = bridge(r#"{"mirror_listen":"0.0.0.0:7000"}"#);
    assert_eq!(
        set.files[0].1,
        br#"{"mirror_listen":"0.0.0.0:7000"}"#.to_vec()
    );
    assert_eq!(b.ready_target(), (BRIDGE_ADMIN_PORT, "/ready"));
    assert_eq!(b.volumes[0].1, "/var/lib/tpx-bridge");
}

#[test]
fn the_replayer_is_a_job_sharing_the_bridges_volume() {
    let r = replay("{}");
    assert_eq!(r.image, "tpx-replay");
    assert_eq!(r.ready, Ready::Exits);
    assert_eq!(r.cmd, ["--config", REPLAY_CONFIG_PATH]);
    assert_eq!(r.files, [(REPLAY_CONFIG_PATH.to_owned(), b"{}".to_vec())]);
    assert_eq!(
        r.volumes,
        [("bridge".to_owned(), "/var/lib/tpx-bridge".to_owned())]
    );
    assert_eq!(r.ready_target(), (0, ""));
}
