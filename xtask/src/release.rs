//! `xtask release --dry-run | --version <v>`: the release artifacts for this
//! host's architecture, their checksums, and proof the module loads (P12).
//!
//! It builds what the Docker tiers build: the module `.so` comes out of the
//! module image (`deploy/docker/module.Dockerfile`), the binaries are the
//! static musl builds the service images copy. It writes them under
//! [`DIST`] with `SHA256SUMS`, checks every artifact is listed once with a
//! digest that matches, then loads the `.so` into a stock Envoy v1.37.0
//! container and sends it a request, which only the module can answer the
//! way [`judge_load`] wants. It publishes nothing: the tag-triggered
//! workflow (`.github/workflows/release.yml`) runs it once per architecture
//! and attaches what it leaves in [`DIST`].

use std::path::Path;

use crate::proc::{Outcome, capture, on_path, run as exec};

/// The Envoy release the module is built against and must be loaded into.
pub const ENVOY_VERSION: &str = "v1.37.0";
/// That release's stock image.
pub const ENVOY_IMAGE: &str = "mirror.gcr.io/envoyproxy/envoy:v1.37.0";
/// The binaries released beside the module.
pub const BINARIES: &[&str] = &[
    "tpx-extproc",
    "tpx-bridge",
    "tpx-replay",
    "tpx-mock-resolver",
];
/// The images `xtask images` builds for them, the module's first.
pub const IMAGES: &[&str] = &["module", "extproc", "bridge", "replay", "mock-resolver"];
/// Where the artifacts and `SHA256SUMS` are written.
pub const DIST: &str = "target/dist";
/// The version a dry run stamps on its artifacts.
pub const DRY_RUN_VERSION: &str = "0.0.0-dry-run";
/// The checksum file's name.
pub const SUMS: &str = "SHA256SUMS";

/// Where the module sits inside the module image.
const MODULE_IN_IMAGE: &str = "/usr/local/lib/libtpx_module.so";
/// Attempts, half a second apart, at the loaded Envoy before giving up.
const LOAD_ATTEMPTS: u32 = 60;

/// The version to stamp, from `--dry-run` or `--version <v>`.
///
/// # Errors
///
/// Anything else, or a version that is not `MAJOR.MINOR.PATCH` with an
/// optional `-suffix` (a tag's `v` is stripped).
pub fn parse(args: &[&str]) -> Result<String, String> {
    const USAGE: &str = "usage: xtask release --dry-run | --version <MAJOR.MINOR.PATCH>";
    let v = match args {
        ["--dry-run"] => return Ok(DRY_RUN_VERSION.into()),
        ["--version", v] => v.strip_prefix('v').unwrap_or(v),
        _ => return Err(USAGE.into()),
    };
    let (core, suffix) = v.split_once('-').unwrap_or((v, "x"));
    let numbers: Vec<&str> = core.split('.').collect();
    let ok = numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if ok {
        Ok(v.to_owned())
    } else {
        Err(format!(
            "release: version {v:?} is not MAJOR.MINOR.PATCH\n{USAGE}"
        ))
    }
}

/// Where an artifact comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A file inside a built image.
    Image {
        /// The image tag.
        tag: &'static str,
        /// The file's path in it.
        path: &'static str,
    },
    /// A file in the workspace, relative to its root.
    File(String),
}

/// One released file: its name under [`DIST`] and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub source: Source,
}

/// The artifacts for `version` on `arch` (`x86_64`, `aarch64`): the module
/// named for the Envoy it loads into, then each binary.
#[must_use]
pub fn artifacts(version: &str, arch: &str) -> Vec<Artifact> {
    let mut out = vec![Artifact {
        name: format!("libtpx_module-{version}-linux-{arch}-envoy-{ENVOY_VERSION}.so"),
        source: Source::Image {
            tag: "tpx-module:dev",
            path: MODULE_IN_IMAGE,
        },
    }];
    out.extend(BINARIES.iter().map(|bin| Artifact {
        name: format!("{bin}-{version}-linux-{arch}"),
        source: Source::File(format!("target/{arch}-unknown-linux-musl/release/{bin}")),
    }));
    out
}

/// `sums` (as `sha256sum` writes it) lists every one of `names` exactly
/// once, each with a 64-digit hex digest, and nothing else.
///
/// # Errors
///
/// The first malformed line, missing name, duplicate, or stranger.
pub fn check_sums(sums: &str, names: &[String]) -> Outcome {
    let mut seen: Vec<&str> = Vec::new();
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let (digest, name) = line
            .split_once("  ")
            .ok_or_else(|| format!("release: {SUMS} line {line:?} is not `<digest>  <name>`"))?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("release: {SUMS} digest for {name} is not SHA-256"));
        }
        if !names.iter().any(|n| n == name) {
            return Err(format!(
                "release: {SUMS} lists {name}, which is not an artifact"
            ));
        }
        if seen.contains(&name) {
            return Err(format!("release: {SUMS} lists {name} twice"));
        }
        seen.push(name);
    }
    match names.iter().find(|n| !seen.contains(&n.as_str())) {
        Some(n) => Err(format!("release: {SUMS} does not list {n}")),
        None => Ok(()),
    }
}

/// A stock Envoy bootstrap that loads `tpx_module` with a resolver socket
/// that does not exist. Its only route answers 200 `no module`, so a 503
/// naming the resolver can only come from the module.
#[must_use]
pub fn load_bootstrap() -> String {
    r#"static_resources:
  listeners:
  - name: release-check
    address: { socket_address: { address: 0.0.0.0, port_value: 10000 } }
    filter_chains:
    - filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: release
          route_config:
            virtual_hosts:
            - name: all
              domains: ['*']
              routes:
              - match: { prefix: / }
                direct_response: { status: 200, body: { inline_string: no module } }
          http_filters:
          - name: envoy.filters.http.dynamic_modules
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.dynamic_modules.v3.DynamicModuleFilter
              dynamic_module_config: { name: tpx_module }
              filter_name: tpx
              filter_config:
                '@type': type.googleapis.com/google.protobuf.StringValue
                value: '{"resolver_socket":"/run/tpx/absent.sock","resolver_deadline_ms":50}'
          - name: envoy.filters.http.router
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.router.v3.Router
"#
    .to_owned()
}

/// The loaded Envoy's answer proves the module ran: 503 and the resolver
/// named, not the route's 200.
///
/// # Errors
///
/// Any other answer.
pub fn judge_load(status: u16, body: &str) -> Outcome {
    if status == 503 && body.contains("resolver_unavailable") {
        Ok(())
    } else {
        Err(format!(
            "release: the module did not answer in stock Envoy {ENVOY_VERSION}: {status} {body:?}"
        ))
    }
}

/// `curl -w` output: the body, a newline, then the status.
fn split_status(out: &str) -> Option<(u16, &str)> {
    let (body, status) = out.rsplit_once('\n')?;
    Some((status.trim().parse().ok()?, body))
}

/// `xtask release`.
pub fn run(root: &Path, args: &[&str]) -> Outcome {
    let version = parse(args)?;
    for bin in ["docker", "curl", "sha256sum"] {
        if !on_path(bin) {
            return Err(format!("release: needs `{bin}` on PATH"));
        }
    }
    for image in IMAGES {
        crate::images::build(root, image)?;
    }
    let dist = root.join(DIST);
    let _ = std::fs::remove_dir_all(&dist);
    std::fs::create_dir_all(&dist).map_err(|e| format!("{}: {e}", dist.display()))?;
    let list = artifacts(&version, std::env::consts::ARCH);
    for a in &list {
        collect(root, &dist, a)?;
    }
    let names: Vec<String> = list.iter().map(|a| a.name.clone()).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let sums = capture(&dist, "sha256sum", &refs)?;
    std::fs::write(dist.join(SUMS), &sums).map_err(|e| format!("{SUMS}: {e}"))?;
    exec(&dist, "sha256sum", &["--check", "--strict", SUMS], &[])?;
    check_sums(&sums, &names)?;
    load(root, &dist.join(&names[0]))?;
    println!(
        "release: {version} for {} in {DIST}",
        std::env::consts::ARCH
    );
    Ok(())
}

fn collect(root: &Path, dist: &Path, a: &Artifact) -> Outcome {
    let to = dist.join(&a.name);
    match &a.source {
        Source::File(from) => std::fs::copy(root.join(from), &to)
            .map(drop)
            .map_err(|e| format!("release: {from}: {e}")),
        Source::Image { tag, path } => {
            let id = capture(root, "docker", &["create", tag])?;
            let id = id.trim();
            let copied = exec(
                root,
                "docker",
                &["cp", &format!("{id}:{path}"), &to.to_string_lossy()],
                &[],
            );
            let _ = capture(root, "docker", &["rm", id]);
            copied
        }
    }
}

/// Run stock Envoy with `module` mounted and judge one request.
fn load(root: &Path, module: &Path) -> Outcome {
    let yaml = root.join("target/release-check.yaml");
    std::fs::write(&yaml, load_bootstrap()).map_err(|e| format!("{}: {e}", yaml.display()))?;
    let id = capture(
        root,
        "docker",
        &[
            "run",
            "-d",
            "-p",
            "127.0.0.1::10000",
            "-e",
            "ENVOY_DYNAMIC_MODULES_SEARCH_PATH=/opt/tpx",
            "-v",
            &format!("{}:/opt/tpx/libtpx_module.so:ro", module.display()),
            "-v",
            &format!("{}:/etc/envoy/envoy.yaml:ro", yaml.display()),
            ENVOY_IMAGE,
        ],
    )?;
    let id = id.trim().to_owned();
    let judged = ask(root, &id);
    if judged.is_err() {
        let _ = exec(root, "docker", &["logs", "--tail", "40", &id], &[]);
    }
    let _ = capture(root, "docker", &["rm", "-f", &id]);
    judged
}

fn ask(root: &Path, id: &str) -> Outcome {
    let port = capture(root, "docker", &["port", id, "10000/tcp"])?;
    let addr = port
        .lines()
        .find(|l| l.starts_with("127.0.0.1:"))
        .ok_or_else(|| format!("release: no published port in {port:?}"))?;
    let url = format!("http://{}/v1/namespaces", addr.trim());
    let mut last = String::new();
    for _ in 0..LOAD_ATTEMPTS {
        let curl = [
            "-s",
            "-H",
            "authorization: Bearer release-check",
            "-w",
            "\n%{http_code}",
            &url,
        ];
        match capture(root, "curl", &curl) {
            Ok(out) => match split_status(&out) {
                Some((status, body)) => return judge_load(status, body),
                None => last = out,
            },
            Err(e) => last = e,
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(format!("release: Envoy never answered: {last}"))
}

#[cfg(test)]
#[path = "release_tests.rs"]
mod tests;
