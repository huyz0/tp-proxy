use super::*;
use crate::module_capture::{LARGE_MIRRORS_IN_FLIGHT, LARGE_MIRRORS_PENDING};

fn local(upstream: &str) -> [RegionCluster<'_>; 1] {
    [RegionCluster {
        name: "local",
        upstream,
        tls_sni: None,
    }]
}

#[test]
fn the_module_bootstrap_routes_each_region_and_injects_only_upstream() {
    let regions = [
        RegionCluster {
            name: "local",
            upstream: "mock:8080",
            tls_sni: None,
        },
        RegionCluster {
            name: "b",
            upstream: "mf:8787",
            tls_sni: None,
        },
    ];
    let y = module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: Some((10001, "mock:8080")),
        regions: &regions,
        filter_config: r#"{"decision_header":true,"x":"it's"}"#,
        capture: None,
    })
    .unwrap();
    assert!(
        y.contains("exact: b } }] }\n                route: { cluster: tpuf_b"),
        "{y}"
    );
    assert!(y.contains("socket_address: { address: mf, port_value: 8787 }"));
    assert!(
        y.contains(r#"value: '{"decision_header":true,"x":"it''s"}'"#),
        "{y}"
    );
    assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 2);
    assert!(y.contains("- name: plain\n    type: STRICT_DNS"));
    assert!(y.contains("port_value: 10001"));
    assert!(!y.contains("access_log"), "no capture, no access log");
    assert!(!y.contains("request_mirror_policies"));
    assert!(y.contains("http_protocol_options: {}") && !y.contains("UpstreamTlsContext"));
}

/// P12.14: a body the filter marks large is mirrored, first, to a cluster
/// of its own, and only that cluster limits mirrors in flight.
#[test]
fn large_bodies_mirror_to_a_cluster_that_limits_them_in_flight() {
    let y = module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: None,
        regions: &local("mf:8787"),
        filter_config: "{}",
        capture: Some(Capture {
            mirror: "bridge:9090",
            access_log: "bridge:9091",
            compare_port: None,
        }),
    })
    .unwrap();
    let large = y
        .find("present_match: true }, { name: x-tpx-mirror, string_match: { exact: large } }] }")
        .unwrap();
    let mirrored = y.find("present_match: true }] }").unwrap();
    assert!(large < mirrored, "{y}");
    assert!(y.contains("- cluster: tpx_bridge_large\n"));
    // P12.14: only the large-body cluster limits mirrors in flight.
    let breakers = "  - name: tpx_bridge_large\n    type: STRICT_DNS";
    let at = y.find(breakers).unwrap();
    let limit = format!(
        "max_requests: {LARGE_MIRRORS_IN_FLIGHT}, max_pending_requests: {LARGE_MIRRORS_PENDING}"
    );
    assert!(y[at..].find(&limit).unwrap() < y[at..].find("  - name: tpx_bridge_als").unwrap());
    assert_eq!(y.matches("circuit_breakers").count(), 1);
}

#[test]
fn capture_mirrors_captured_routes_and_logs_them_to_the_bridge() {
    let y = module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: None,
        regions: &local("mf:8787"),
        filter_config: "{}",
        capture: Some(Capture {
            mirror: "bridge:9090",
            access_log: "bridge:9091",
            compare_port: Some(10002),
        }),
    })
    .unwrap();
    // The mirrored routes come first and need x-tpx-route; the plain one
    // still serves everything else.
    let mirrored = y.find("present_match: true }] }").unwrap();
    let plain = y
        .find("exact: local } }] }\n                route: { cluster: tpuf_local")
        .unwrap();
    assert!(mirrored < plain, "{y}");
    assert_eq!(
        y.matches("request_mirror_policies").count(),
        2,
        "not on the compare listener"
    );
    assert!(y.contains("- cluster: tpx_bridge\n"));
    assert_eq!(y.matches("envoy.access_loggers.http_grpc").count(), 1);
    assert_eq!(
        y.matches("- remove: x-request-id").count(),
        1,
        "a client never picks the id the bridge joins by"
    );
    assert!(y.contains("header_filter: { header: { name: x-tpx-route, present_match: true } }"));
    for h in LOGGED_HEADERS {
        assert!(y.contains(&format!("                - {h}\n")), "{h}");
    }
    assert!(
        !y.contains("- authorization"),
        "never log a credential header"
    );
    assert!(y.contains("- name: tpx_nocapture") && y.contains("port_value: 10002"));
    assert!(y.contains("- name: tpx_bridge_als"));
    let als = &y[y.find("- name: tpx_bridge_als").unwrap()..];
    assert!(als.contains("http2_protocol_options: {}"));
    let mirror =
        &y[y.find("- name: tpx_bridge\n").unwrap()..y.find("- name: tpx_bridge_als").unwrap()];
    assert!(
        mirror.contains("http2_protocol_options: {}"),
        "one stream per mirror on one connection keeps their order"
    );
    assert!(
        !als.contains("FILTER_STATE"),
        "the bridge never gets the credential"
    );
    assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 1);
}

#[test]
fn bad_module_bootstraps_are_refused() {
    let b = |regions: &[RegionCluster<'_>]| {
        module_bootstrap(&ModuleBootstrap {
            listen_port: 1,
            plain: None,
            regions,
            filter_config: "{}",
            capture: None,
        })
    };
    assert!(b(&[]).unwrap_err().contains("at least one region"));
    assert!(b(&local("nope")).unwrap_err().contains("host:port"));
    let bad = [RegionCluster {
        name: "a b",
        upstream: "m:1",
        tls_sni: None,
    }];
    assert!(b(&bad).unwrap_err().contains("not a valid"));
}

#[test]
fn deploy_module_yaml_is_the_generated_one() {
    let y = deploy_bootstrap().unwrap();
    assert_eq!(y.matches("UpstreamTlsContext").count(), 2);
    // Two turbopuffer regions and the bridge's three clusters.
    assert_eq!(y.matches("http2_protocol_options").count(), 5);
    // Each region mirrors large and other bodies to their own cluster.
    assert_eq!(y.matches("request_mirror_policies").count(), 4);
    assert!(y.contains("socket_address: { address: 127.0.0.1, port_value: 9090 }"));
    // Every TLS cluster verifies the peer: the tenants' keys go to it.
    assert_eq!(y.matches(TRUSTED_CA).count(), 2);
    assert_eq!(y.matches("san_type: DNS").count(), 2);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/envoy/module.yaml"
    );
    if std::env::var_os("TPX_REGENERATE").is_some() {
        std::fs::write(path, format!("{DEPLOY_HEADER}{y}")).unwrap();
    }
    let file = std::fs::read_to_string(path).unwrap();
    assert!(file.starts_with(DEPLOY_HEADER), "keep the header");
    let start = file.find("admin:").unwrap();
    assert_eq!(
        file[start..],
        y,
        "deploy/envoy/module.yaml drifted from deploy_bootstrap; regenerate it"
    );
}
