use super::*;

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

#[test]
fn capture_adds_the_filter_block_and_the_bridge_cluster() {
    let y = module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: None,
        regions: &local("mf:8787"),
        filter_config: r#"{"decision_header":true}"#,
        capture: Some(Capture {
            bridge: "bridge:9090",
            filter: r#"{"admit_timeout_ms":800,"cluster":"elsewhere"}"#,
            compare_port: Some(10002),
        }),
    })
    .unwrap();
    assert!(
        y.contains(r#"value: '{"capture":{"admit_timeout_ms":800,"cluster":"tpx_bridge"},"decision_header":true}'"#),
        "{y}"
    );
    assert_eq!(
        y.matches(r#""capture""#).count(),
        1,
        "not on the compare listener"
    );
    assert!(y.contains("- name: tpx_nocapture") && y.contains("port_value: 10002"));
    assert!(!y.contains("request_mirror_policies") && !y.contains("access_log"));
    assert_eq!(
        y.matches("- remove: x-request-id").count(),
        1,
        "a client never picks the id the bridge dedupes by"
    );
    let bridge = &y[y.find("- name: tpx_bridge\n").unwrap()..];
    assert!(
        bridge.contains("http2_protocol_options: {}"),
        "a worker's capture streams share one connection"
    );
    assert!(bridge.contains("max_requests: 65536"));
    assert!(
        !bridge.contains("FILTER_STATE"),
        "the bridge never gets the credential"
    );
    assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 1);
    for bad in ["[]", "{"] {
        let e = module_bootstrap(&ModuleBootstrap {
            listen_port: 1,
            plain: None,
            regions: &local("m:1"),
            filter_config: "{}",
            capture: Some(Capture {
                bridge: "b:1",
                filter: bad,
                compare_port: None,
            }),
        });
        assert!(e.is_err(), "{bad}");
    }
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
    // Two turbopuffer regions and the bridge.
    assert_eq!(y.matches("http2_protocol_options").count(), 3);
    assert!(y.contains(r#""capture":{"cluster":"tpx_bridge"}"#));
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

/// P17-AC3: both shipped bootstraps answer `/healthz` in Envoy, before
/// the brain sees the request.
#[test]
fn p17_ac3_both_bootstraps_answer_healthz_before_the_brain() {
    for (y, brain) in [
        (
            deploy_bootstrap().unwrap(),
            "envoy.filters.http.dynamic_modules",
        ),
        (
            crate::extproc_yaml::deploy_extproc_bootstrap().unwrap(),
            "envoy.filters.http.ext_proc",
        ),
    ] {
        let health = y
            .find("envoy.filters.http.health_check")
            .expect("a health check");
        assert!(health < y.find(brain).unwrap(), "{y}");
        assert!(y.contains("pass_through_mode: false"));
        assert!(y.contains("string_match: { exact: /healthz }"));
    }
}
