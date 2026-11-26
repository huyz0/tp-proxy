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
//! - `bridge`: `tpx-bridge:dev`, the same for `crates/tpx-bridge`, with
//!   `musl-gcc` compiling librdkafka (`deploy/docker/bridge.Dockerfile`, P09).
//! - `replay`: `tpx-replay:dev`, the replayer, built the same way as the
//!   bridge (`deploy/docker/replay.Dockerfile`, P10).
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
    /// The binary links C code (librdkafka; mimalloc in ext_proc, P18 L13),
    /// so the musl build needs `musl-gcc` as its C compiler.
    pub links_c: bool,
}

/// Every service image `xtask images` can build.
pub const SERVICES: &[Service] = &[
    Service {
        name: "minifugu",
        dockerfile: "deploy/docker/minifugu.Dockerfile",
        tag: "tpx-minifugu:0.2.2",
        static_bin: None,
        links_c: false,
    },
    Service {
        name: "mock-tpuf",
        dockerfile: "deploy/docker/mock-tpuf.Dockerfile",
        tag: "tpx-mock-tpuf:dev",
        static_bin: Some("tpx-mock-tpuf"),
        links_c: false,
    },
    Service {
        name: "mock-resolver",
        dockerfile: "deploy/docker/mock-resolver.Dockerfile",
        tag: "tpx-mock-resolver:dev",
        static_bin: Some("tpx-mock-resolver"),
        links_c: false,
    },
    Service {
        name: "extproc",
        dockerfile: "deploy/docker/extproc.Dockerfile",
        tag: "tpx-extproc:dev",
        static_bin: Some("tpx-extproc"),
        links_c: true,
    },
    Service {
        name: "bridge",
        dockerfile: "deploy/docker/bridge.Dockerfile",
        tag: "tpx-bridge:dev",
        static_bin: Some("tpx-bridge"),
        links_c: true,
    },
    Service {
        name: "replay",
        dockerfile: "deploy/docker/replay.Dockerfile",
        tag: "tpx-replay:dev",
        static_bin: Some("tpx-replay"),
        links_c: true,
    },
];

/// One command of an image build, run from the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub bin: &'static str,
    pub args: Vec<String>,
    /// Environment for this command only.
    pub envs: Vec<(String, String)>,
}

/// The musl target for this host's architecture.
pub fn musl_target() -> String {
    format!("{}-unknown-linux-musl", std::env::consts::ARCH)
}

/// The `cc` crate's per-target C compiler variable, `CC_x86_64_unknown_linux_musl`.
pub fn cc_var(target: &str) -> String {
    format!("CC_{}", target.replace('-', "_"))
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
                envs: Vec::new(),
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
                // librdkafka's own `configure` reads plain `CC`; the `cc`
                // crate reads the per-target name.
                envs: if service.links_c {
                    vec![
                        ("CC".into(), "musl-gcc".into()),
                        (cc_var(&target), "musl-gcc".into()),
                    ]
                } else {
                    Vec::new()
                },
            });
            steps.push(Step {
                bin: "mkdir",
                args: vec!["-p".into(), context.clone()],
                envs: Vec::new(),
            });
            steps.push(Step {
                bin: "cp",
                args: vec![
                    format!("target/{target}/release/{bin}"),
                    format!("{context}/{bin}"),
                ],
                envs: Vec::new(),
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
        envs: Vec::new(),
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
        if service.links_c && !on_path("musl-gcc") {
            return Err(format!(
                "`images {name}` links C code and needs `musl-gcc` (apt-get install musl-tools)"
            ));
        }
        let proxy = proxy_flags(&|k| std::env::var(k).ok());
        for step in service_steps(service, &proxy) {
            let args: Vec<&str> = step.args.iter().map(String::as_str).collect();
            let envs: Vec<(&str, &str)> = step
                .envs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            run(root, step.bin, &args, &envs)?;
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
#[path = "images_tests.rs"]
mod tests;
