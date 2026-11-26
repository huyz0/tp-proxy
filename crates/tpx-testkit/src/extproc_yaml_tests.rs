use super::*;

fn regions() -> [RegionCluster<'static>; 2] {
    [
        RegionCluster {
            name: "local",
            upstream: "mf:8787",
            tls_sni: None,
        },
        RegionCluster {
            name: "b",
            upstream: "mock:8080",
            tls_sni: None,
        },
    ]
}

fn sample(plain: Option<(u16, &str)>) -> Result<String, String> {
    extproc_bootstrap(&ExtProcBootstrap {
        listen_port: 10000,
        plain,
        regions: &regions(),
        socket: "/run/tpx/extproc.sock",
        message_timeout_ms: 2_500,
        compare: None,
        capture: false,
    })
}

#[test]
fn the_extproc_bootstrap_routes_like_the_module_and_moves_the_key_into_filter_state() {
    let y = sample(Some((10001, "mock:8080"))).unwrap();
    assert!(
        y.contains("exact: b } }] }\n                route: { cluster: tpuf_b"),
        "{y}"
    );
    assert!(y.contains("direct_response: { status: 502"));
    assert!(y.contains("failure_mode_allow: false"));
    assert!(y.contains("message_timeout: 2.500s"));
    assert!(y.contains("max_message_timeout: 60s"), "a capture's hold");
    assert!(y.contains("pipe: { path: /run/tpx/extproc.sock }"));
    assert!(y.contains(&format!("processing_mode: {BASE_MODE}")));
    for m in ALLOWED_MODES {
        assert!(y.contains(&format!("              - {m}\n")), "{m}");
    }
    // The credential: into filter state, out of the headers, before the
    // router; and only the turbopuffer clusters turn it into a header.
    let ext = y.find("envoy.filters.http.ext_proc").unwrap();
    let state = y.find("envoy.filters.http.set_filter_state").unwrap();
    let strip = y.find("- remove: x-tpx-credential").unwrap();
    let router = y.find("envoy.filters.http.router").unwrap();
    assert!(ext < state && state < strip && strip < router);
    assert!(y.contains("%REQ(x-tpx-credential)%"));
    assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 2);
    assert!(!y.contains("dynamic_modules"));
    assert!(y.contains("- name: plain\n    type: STRICT_DNS"));
    assert!(!y.contains("access_log"), "P09 adds the access log");
}

#[test]
fn bad_extproc_bootstraps_are_refused() {
    let b = |socket: &'static str, regions: &'static [RegionCluster<'static>]| {
        extproc_bootstrap(&ExtProcBootstrap {
            listen_port: 1,
            plain: None,
            regions,
            socket,
            message_timeout_ms: 1,
            compare: None,
            capture: false,
        })
    };
    assert!(
        b("rel.sock", DEPLOY_REGIONS)
            .unwrap_err()
            .contains("absolute")
    );
    assert!(b("/a b", DEPLOY_REGIONS).unwrap_err().contains("absolute"));
    assert!(b("/s", &[]).unwrap_err().contains("at least one region"));
    assert!(sample(Some((1, "nope"))).unwrap_err().contains("host:port"));
    let compare = extproc_bootstrap(&ExtProcBootstrap {
        compare: Some((2, "rel.sock")),
        ..ExtProcBootstrap {
            listen_port: 1,
            plain: None,
            regions: DEPLOY_REGIONS,
            socket: "/s",
            message_timeout_ms: 1,
            compare: None,
            capture: false,
        }
    });
    assert!(compare.unwrap_err().contains("absolute"));
}

/// The capture tier's comparison leg: a second listener to a second
/// service, each on its own ext_proc cluster.
#[test]
fn a_compare_listener_reaches_its_own_service() {
    let y = extproc_bootstrap(&ExtProcBootstrap {
        listen_port: 10000,
        plain: None,
        regions: &regions(),
        socket: "/run/tpx/extproc.sock",
        message_timeout_ms: 1_000,
        compare: Some((10002, "/run/tpx/nocapture.sock")),
        capture: true,
    })
    .unwrap();
    assert!(y.contains("port_value: 10002"));
    assert!(y.contains("cluster_name: tpx_extproc_nocapture }"));
    assert!(y.contains("pipe: { path: /run/tpx/nocapture.sock }"));
    assert_eq!(y.matches("envoy.filters.http.ext_proc\n").count(), 2);
    // Only the capturing listener drops a client's request id.
    assert_eq!(y.matches("- remove: x-request-id").count(), 1);
    assert!(y.find("- remove: x-request-id").unwrap() < y.find("port_value: 10002").unwrap());
}

#[test]
fn deploy_extproc_yaml_is_the_generated_one() {
    let y = deploy_extproc_bootstrap().unwrap();
    assert_eq!(y.matches("UpstreamTlsContext").count(), 2);
    assert!(y.contains("message_timeout: 1.000s"));
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/envoy/extproc.yaml"
    );
    if std::env::var_os("TPX_REGENERATE").is_some() {
        std::fs::write(path, format!("{DEPLOY_EXTPROC_HEADER}{y}")).unwrap();
    }
    let file = std::fs::read_to_string(path).unwrap();
    assert!(file.starts_with(DEPLOY_EXTPROC_HEADER), "keep the header");
    let start = file.find("admin:").unwrap();
    assert_eq!(
        file[start..],
        y,
        "deploy/envoy/extproc.yaml drifted from deploy_extproc_bootstrap; regenerate it"
    );
}
