//! `xtask images <name>`: build the Docker images the Docker tiers run.
//!
//! - `module`: stock `envoyproxy/envoy:v1.37.0` plus `crates/tpx-module`
//!   (`deploy/docker/module.Dockerfile`, P01.1).
//! - `probe`: the same image around the P01 spike module, for re-running the
//!   P01 probes in an image rather than with the module mounted.
//! - `minifugu`: `tpx-minifugu:0.2.2`, built from crates.io inside the Rust
//!   image (`deploy/docker/minifugu.Dockerfile`, P02.5).
//! - `mock-tpuf`: `tpx-mock-tpuf:dev`, a static musl build of
//!   `crates/tpx-mock-tpuf` on `scratch` (`deploy/docker/mock-tpuf.Dockerfile`).
//! - `mock-resolver`: `tpx-mock-resolver:dev`, the same for
//!   `crates/tpx-mock-resolver` (`deploy/docker/mock-resolver.Dockerfile`, P07).
//! - `extproc`: `tpx-extproc:dev`, the same for `crates/tpx-extproc`
//!   (`deploy/docker/extproc.Dockerfile`, P11).
//!
//! Behind a TLS-intercepting proxy, set `TPX_BUILD_CA_CERT` to its CA file:
//! every image build then use the host network, receive `HTTPS_PROXY` and
//! `HTTP_PROXY` as build arguments, and get the CA as the `cacert` build
//! secret. Unset, the builds are plain `docker build`.

use std::path::Path;

use crate::proc::{Outcome, on_path, run};

/// A service image built from its own Dockerfile rather than the module one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    pub name: &'static str,
    pub dockerfile: &'static str,
    pub tag: &'static str,
    /// A workspace binary built on the host as a static musl executable and
    /// placed alone in the build context. `None` builds from `deploy/docker`.
    pub static_bin: Option<&'static str>,
}

/// Every service image `xtask images` can build.
pub const SERVICES: &[Service] = &[
    Service {
        name: "minifugu",
        dockerfile: "deploy/docker/minifugu.Dockerfile",
        tag: "tpx-minifugu:0.2.2",
        static_bin: None,
    },
    Service {
        name: "mock-tpuf",
        dockerfile: "deploy/docker/mock-tpuf.Dockerfile",
        tag: "tpx-mock-tpuf:dev",
        static_bin: Some("tpx-mock-tpuf"),
    },
    Service {
        name: "mock-resolver",
        dockerfile: "deploy/docker/mock-resolver.Dockerfile",
        tag: "tpx-mock-resolver:dev",
        static_bin: Some("tpx-mock-resolver"),
    },
    Service {
        name: "extproc",
        dockerfile: "deploy/docker/extproc.Dockerfile",
        tag: "tpx-extproc:dev",
        static_bin: Some("tpx-extproc"),
    },
];

/// One command of an image build, run from the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub bin: &'static str,
    pub args: Vec<String>,
}

/// The musl target for this host's architecture.
pub fn musl_target() -> String {
    format!("{}-unknown-linux-musl", std::env::consts::ARCH)
}

/// The `docker build` flags for a build behind a TLS-intercepting proxy,
/// read through `get`: empty unless `TPX_BUILD_CA_CERT` is set.
pub fn proxy_flags(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let Some(ca) = get("TPX_BUILD_CA_CERT").filter(|c| !c.is_empty()) else {
        return Vec::new();
    };
    let mut flags = vec!["--network".into(), "host".into()];
    // Both spellings: curl and cargo read either, apt only the lowercase one.
    for var in ["HTTPS_PROXY", "HTTP_PROXY"] {
        if let Some(v) = get(var).or_else(|| get(&var.to_lowercase())) {
            for name in [var.to_owned(), var.to_lowercase()] {
                flags.extend(["--build-arg".into(), format!("{name}={v}")]);
            }
        }
    }
    flags.extend(["--secret".into(), format!("id=cacert,src={ca}")]);
    flags
}

/// The commands that build `service`, with `proxy` from [`proxy_flags`].
pub fn service_steps(service: &Service, proxy: &[String]) -> Vec<Step> {
    let mut steps = Vec::new();
    let context = match service.static_bin {
        None => "deploy/docker".to_owned(),
        Some(bin) => {
            let target = musl_target();
            let context = format!("target/images/{}", service.name);
            steps.push(Step {
                bin: "rustup",
                args: vec!["target".into(), "add".into(), target.clone()],
            });
            steps.push(Step {
                bin: "cargo",
                args: [
                    "build",
                    "--release",
                    "--locked",
                    "-p",
                    bin,
                    "--target",
                    &target,
                ]
                .map(String::from)
                .to_vec(),
            });
            steps.push(Step {
                bin: "mkdir",
                args: vec!["-p".into(), context.clone()],
            });
            steps.push(Step {
                bin: "cp",
                args: vec![
                    format!("target/{target}/release/{bin}"),
                    format!("{context}/{bin}"),
                ],
            });
            context
        }
    };
    let mut args: Vec<String> = vec!["build".into(), "-f".into(), service.dockerfile.into()];
    args.extend(proxy.iter().cloned());
    args.extend(["-t".into(), service.tag.into(), context]);
    steps.push(Step {
        bin: "docker",
        args,
    });
    steps
}

/// One buildable image: where its crate lives, the `.so` stem it produces,
/// and the tag it gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    pub name: &'static str,
    pub crate_dir: &'static str,
    pub lib: &'static str,
    pub tag: &'static str,
}

/// Every image `xtask images` can build.
pub const IMAGES: &[Image] = &[
    Image {
        name: "module",
        crate_dir: "crates/tpx-module",
        lib: "tpx_module",
        tag: "tpx-module:dev",
    },
    Image {
        name: "probe",
        crate_dir: "spikes/p01-envoy/module",
        lib: "tpx_p01_probe",
        tag: "tpx-p01-probe:dev",
    },
];

const DOCKERFILE: &str = "deploy/docker/module.Dockerfile";

/// The `docker build` arguments for `image`, run from the repository root.
pub fn build_args(image: &Image) -> Vec<String> {
    vec![
        "build".into(),
        "-f".into(),
        DOCKERFILE.into(),
        "--build-arg".into(),
        format!("CRATE={}", image.crate_dir),
        "--build-arg".into(),
        format!("LIB={}", image.lib),
        "-t".into(),
        image.tag.into(),
        ".".into(),
    ]
}

/// Look up an image by name, naming the valid ones (or the phase that adds
/// it) when the name is unknown.
pub fn find(name: &str) -> Result<&'static Image, String> {
    IMAGES.iter().find(|i| i.name == name).ok_or_else(|| {
        let names: Vec<_> = IMAGES
            .iter()
            .map(|i| i.name)
            .chain(SERVICES.iter().map(|s| s.name))
            .collect();
        format!(
            "unknown image `{name}`; expected one of: {}",
            names.join(", ")
        )
    })
}

/// `xtask images <name>`.
pub fn build(root: &Path, name: &str) -> Outcome {
    if let Some(service) = SERVICES.iter().find(|s| s.name == name) {
        if !on_path("docker") {
            return Err("`images` needs `docker` on PATH".into());
        }
        let proxy = proxy_flags(&|k| std::env::var(k).ok());
        for step in service_steps(service, &proxy) {
            let args: Vec<&str> = step.args.iter().map(String::as_str).collect();
            run(root, step.bin, &args, &[])?;
        }
        return Ok(());
    }
    let image = find(name)?;
    if !root.join(image.crate_dir).join("Cargo.toml").is_file() {
        return Err(format!("{}/Cargo.toml is missing", image.crate_dir));
    }
    if !on_path("docker") {
        return Err("`images` needs `docker` on PATH".into());
    }
    let mut args = build_args(image);
    let at = args.len() - 1;
    args.splice(at..at, proxy_flags(&|k| std::env::var(k).ok()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run(root, "docker", &args, &[])
}

#[cfg(test)]
mod tests {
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
            err.contains("module, probe, minifugu, mock-tpuf, mock-resolver, extproc"),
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
}
