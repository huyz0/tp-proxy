//! `deploy/envoy/module-one-region.yaml`: the smallest deploy the guide
//! starts from, one turbopuffer region and no capture (P12). Generated from
//! the same [`module_bootstrap`] as the two-region file, and held to it by
//! a test.

use crate::module_yaml::{DEPLOY_FILTER_CONFIG, ModuleBootstrap, RegionCluster, module_bootstrap};

/// The one region.
pub const ONE_REGION: &[RegionCluster<'static>] = &[RegionCluster {
    name: "aws-us-east-1",
    upstream: "aws-us-east-1.turbopuffer.com:443",
    tls_sni: Some("aws-us-east-1.turbopuffer.com"),
}];

/// The comment `deploy/envoy/module-one-region.yaml` starts with.
pub const DEPLOY_ONE_REGION_HEADER: &str = "\
# Generated: tpx-testkit `envoy::deploy_one_region_bootstrap()`. A testkit
# test fails if this file drifts; regenerate with
#   TPX_REGENERATE=1 cargo test -p tpx-testkit deploy_one_region_yaml
#
# The module image (`cargo xtask images module`) in front of one turbopuffer
# region, without capture: the starting point in docs/guide/deploy.md.
# Every grant the resolver returns must name region aws-us-east-1; any other
# region is answered 502 by the catch-all route. Mount the key named by the
# grant's secret_ref at the path credential_files gives, and the resolver's
# socket at /run/tpx. module.yaml adds a second region and capture.
";

/// `deploy/envoy/module-one-region.yaml`'s bootstrap.
///
/// # Errors
///
/// Never for the constants; see [`module_bootstrap`].
pub fn deploy_one_region_bootstrap() -> Result<String, String> {
    module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: None,
        regions: ONE_REGION,
        filter_config: DEPLOY_FILTER_CONFIG,
        capture: None,
    })
    .map(|y| crate::module_yaml::admin_on_localhost(&y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploy_one_region_yaml_is_the_generated_one() {
        let y = deploy_one_region_bootstrap().unwrap();
        assert_eq!(y.matches("UpstreamTlsContext").count(), 1);
        assert!(!y.contains("request_mirror_policies"));
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/envoy/module-one-region.yaml"
        );
        if std::env::var_os("TPX_REGENERATE").is_some() {
            std::fs::write(path, format!("{DEPLOY_ONE_REGION_HEADER}{y}")).unwrap();
        }
        let file = std::fs::read_to_string(path).unwrap();
        assert!(
            file.starts_with(DEPLOY_ONE_REGION_HEADER),
            "keep the header"
        );
        let start = file.find("admin:").unwrap();
        assert_eq!(
            file[start..],
            y,
            "deploy/envoy/module-one-region.yaml drifted; regenerate it"
        );
    }
}
