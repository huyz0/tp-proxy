//! The test containers, as data. Image names and tags here are the ones
//! `cargo xtask images` builds or the plan pins.

use std::time::Duration;

/// How to tell a container is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    /// An HTTP GET to this path on the service port answers 2xx.
    Http(&'static str),
    /// An HTTP GET to this path on another container port answers 2xx.
    HttpOn(u16, &'static str),
    /// A job that runs to completion: never polled and no port published.
    /// Create it with [`crate::containers::create`] and run it with
    /// [`crate::Running::run_once`].
    Exits,
}

/// One container to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    /// Image name.
    pub image: String,
    /// Image tag.
    pub tag: String,
    /// Short name. The container is named `<network>-<alias>`, which is the
    /// host name other containers on the network reach it by
    /// ([`crate::Running::internal_addr`]).
    pub alias: String,
    /// More host names it answers to on the network (`--network-alias`),
    /// such as a real upstream's name a deploy config uses unchanged.
    pub dns_names: Vec<String>,
    /// The port it serves on inside the network.
    pub port: u16,
    /// Further ports to publish to the host.
    pub extra_ports: Vec<u16>,
    /// Environment.
    pub env: Vec<(String, String)>,
    /// Command arguments, replacing the image's `CMD`. [`HOST`] in an
    /// argument becomes the container's host name on the network.
    pub cmd: Vec<String>,
    /// Files copied in before start: container path and contents.
    pub files: Vec<(String, Vec<u8>)>,
    /// Named volumes, `(name, container path)`. The volume is
    /// `<network>-<name>`, so two services naming it on one network share
    /// it; the [`crate::Network`] removes it on drop.
    pub volumes: Vec<(String, String)>,
    /// Readiness check.
    pub ready: Ready,
    /// How long readiness may take.
    pub ready_within: Duration,
    /// Send `Authorization: Bearer` with the readiness check, for services
    /// that refuse requests without one (minifugu). Off by default: Redpanda's
    /// admin API answers 400 to an unexpected credential.
    pub ready_bearer: bool,
    /// The CPUs it may run on (`--cpuset-cpus`, such as `0-1`); any by
    /// default. Capacity runs keep the proxy and its load apart with it.
    pub cpuset: Option<String>,
}

impl Service {
    fn new(image: &str, tag: &str, alias: &str, port: u16, ready: Ready) -> Self {
        Self {
            image: image.to_owned(),
            tag: tag.to_owned(),
            alias: alias.to_owned(),
            dns_names: Vec::new(),
            port,
            extra_ports: Vec::new(),
            env: Vec::new(),
            cmd: Vec::new(),
            files: Vec::new(),
            volumes: Vec::new(),
            ready,
            ready_within: Duration::from_secs(30),
            ready_bearer: false,
            cpuset: None,
        }
    }

    /// Add an environment variable.
    #[must_use]
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Mount the network's volume `name` at `path`.
    #[must_use]
    pub fn with_volume(mut self, name: &str, path: &str) -> Self {
        self.volumes.push((name.to_owned(), path.to_owned()));
        self
    }

    /// Copy a file in before start.
    #[must_use]
    pub fn with_file(mut self, path: &str, contents: &[u8]) -> Self {
        self.files.push((path.to_owned(), contents.to_vec()));
        self
    }

    /// Answer to `name` on the network too.
    #[must_use]
    pub fn with_dns_name(mut self, name: &str) -> Self {
        self.dns_names.push(name.to_owned());
        self
    }

    /// Use a different short name, to run two of the same service.
    #[must_use]
    pub fn with_alias(mut self, alias: &str) -> Self {
        alias.clone_into(&mut self.alias);
        self
    }

    /// The container port and path the readiness check polls.
    #[must_use]
    pub fn ready_target(&self) -> (u16, &'static str) {
        match self.ready {
            Ready::Http(path) => (self.port, path),
            Ready::HttpOn(port, path) => (port, path),
            Ready::Exits => (self.port, ""),
        }
    }

    /// The container name, and host name, on `network`.
    #[must_use]
    pub fn host_on(&self, network: &str) -> String {
        format!("{network}-{}", self.alias)
    }

    /// The command with [`HOST`] replaced by the host name on `network`.
    #[must_use]
    pub fn cmd_on(&self, network: &str) -> Vec<String> {
        let host = self.host_on(network);
        self.cmd.iter().map(|a| a.replace(HOST, &host)).collect()
    }
}

/// Placeholder for the container's own host name in [`Service::cmd`].
pub const HOST: &str = "${HOST}";

/// The mock turbopuffer (`cargo xtask images mock-tpuf`), alias `mock`, on
/// 8080. Configure it with [`Service::with_env`]: `MOCK_LATENCY_MS`,
/// `MOCK_CONTEXT_FIELD`.
#[must_use]
pub fn mock_tpuf() -> Service {
    Service::new(
        "tpx-mock-tpuf",
        "dev",
        "mock",
        8080,
        Ready::Http("/_mock/health"),
    )
}

/// minifugu (`cargo xtask images minifugu`), alias `minifugu`, on 8787. It
/// has no health route; listing namespaces with any bearer key is the check.
#[must_use]
pub fn minifugu() -> Service {
    let mut s = Service::new(
        "tpx-minifugu",
        "0.2.2",
        "minifugu",
        8787,
        Ready::Http("/v1/namespaces"),
    );
    s.ready_bearer = true;
    s
}

/// The mock resolver (`cargo xtask images mock-resolver`), alias
/// `resolver`, answering on `/run/tpx/resolver.sock` in the network's `run`
/// volume ([`RESOLVER_VOLUME`]), with its call counter on 9901. Ready when
/// `/_mock/calls` answers.
#[must_use]
pub fn mock_resolver() -> Service {
    Service::new(
        "tpx-mock-resolver",
        "dev",
        "resolver",
        9901,
        Ready::Http("/_mock/calls"),
    )
    .with_volume(RESOLVER_VOLUME, RESOLVER_DIR)
}

/// The volume the resolver socket lives in, shared with Envoy.
pub const RESOLVER_VOLUME: &str = "run";
/// Where [`RESOLVER_VOLUME`] is mounted in both containers.
pub const RESOLVER_DIR: &str = "/run/tpx";
/// The socket inside [`RESOLVER_DIR`].
pub const RESOLVER_SOCKET: &str = "/run/tpx/resolver.sock";

/// Where Envoy's bootstrap goes; the stock image's `CMD` reads it.
pub const ENVOY_BOOTSTRAP_PATH: &str = "/etc/envoy/envoy.yaml";

/// Stock Envoy, through Google's Docker Hub mirror.
pub const STOCK_ENVOY: &str = "mirror.gcr.io/envoyproxy/envoy";

/// Envoy's admin port in every bootstrap from [`crate::envoy`].
pub const ENVOY_ADMIN_PORT: u16 = 9901;

/// Envoy serving `bootstrap` on `listen_port`, alias `envoy`. With
/// `module_image` (for example `"tpx-module:dev"`, from `cargo xtask images
/// module`; a name without a tag means `:dev`), that image runs instead of
/// stock Envoy v1.37.0 (from `mirror.gcr.io`, as Docker Hub rate-limits), so
/// the dynamic module is on its search path. Ready when admin `/ready`
/// answers.
#[must_use]
pub fn envoy(bootstrap: &str, listen_port: u16, module_image: Option<&str>) -> Service {
    let (image, tag) = module_image.map_or((STOCK_ENVOY, "v1.37.0"), |i| {
        i.split_once(':').unwrap_or((i, "dev"))
    });
    let mut s = Service::new(
        image,
        tag,
        "envoy",
        listen_port,
        Ready::HttpOn(ENVOY_ADMIN_PORT, "/ready"),
    );
    s.extra_ports.push(ENVOY_ADMIN_PORT);
    s.files.push((
        ENVOY_BOOTSTRAP_PATH.to_owned(),
        bootstrap.as_bytes().to_vec(),
    ));
    s
}

/// The module image running `bootstrap` on one worker (P07-AC6 needs one),
/// as the image's own user (uid 101), as the guide runs it: the resolver
/// socket in the shared volume must be open to it (P17, H11).
#[must_use]
pub fn module_envoy(bootstrap: &str, listen_port: u16, image: &str) -> Service {
    let mut s =
        envoy(bootstrap, listen_port, Some(image)).with_volume(RESOLVER_VOLUME, RESOLVER_DIR);
    s.cmd = ["-c", ENVOY_BOOTSTRAP_PATH, "--concurrency", "1"]
        .map(String::from)
        .to_vec();
    s
}

/// Stock Envoy running `bootstrap` on one worker in front of the ext_proc
/// service, sharing the volume its socket is in, as uid 101 like
/// [`module_envoy`].
#[must_use]
pub fn extproc_envoy(bootstrap: &str, listen_port: u16) -> Service {
    let mut s = envoy(bootstrap, listen_port, None).with_volume(RESOLVER_VOLUME, RESOLVER_DIR);
    s.cmd = ["-c", ENVOY_BOOTSTRAP_PATH, "--concurrency", "1"]
        .map(String::from)
        .to_vec();
    s
}

/// The ext_proc service's socket, beside the resolver's.
pub const EXTPROC_SOCKET: &str = "/run/tpx/extproc.sock";
/// Where [`extproc`] puts its filter config.
pub const EXTPROC_CONFIG: &str = "/etc/tpx/extproc.json";
/// The service's metrics side port.
pub const EXTPROC_METRICS_PORT: u16 = 9902;

/// The ext_proc service (`cargo xtask images extproc`), alias `extproc`,
/// reading `config` (the module's filter config JSON), serving on
/// [`EXTPROC_SOCKET`] in the shared volume, with its metrics on
/// [`EXTPROC_METRICS_PORT`]. Ready when `/metrics` answers.
#[must_use]
pub fn extproc(config: &str) -> Service {
    let mut s = Service::new(
        "tpx-extproc",
        "dev",
        "extproc",
        EXTPROC_METRICS_PORT,
        Ready::Http("/metrics"),
    )
    .with_volume(RESOLVER_VOLUME, RESOLVER_DIR)
    .with_file(EXTPROC_CONFIG, config.as_bytes());
    s.cmd = [
        "--config".to_owned(),
        EXTPROC_CONFIG.to_owned(),
        "--socket".to_owned(),
        EXTPROC_SOCKET.to_owned(),
        // The volume is shared with Envoy alone; Envoy runs as uid 101.
        "--socket-mode".to_owned(),
        "0666".to_owned(),
        "--metrics-addr".to_owned(),
        format!("0.0.0.0:{EXTPROC_METRICS_PORT}"),
    ]
    .to_vec();
    s
}

/// Redpanda in dev mode, alias `redpanda`, Kafka on 9092 for containers on
/// the same network (advertised under its host name there). Ready when the admin
/// API on 9644 reports ready. P09 adds a host-reachable listener if its
/// tests consume from the host.
#[must_use]
pub fn redpanda() -> Service {
    let mut s = Service::new(
        "mirror.gcr.io/redpandadata/redpanda",
        "v24.3.1",
        "redpanda",
        9092,
        Ready::HttpOn(9644, "/v1/status/ready"),
    );
    s.extra_ports.push(9644);
    s.cmd = [
        "redpanda",
        "start",
        "--mode",
        "dev-container",
        "--smp",
        "1",
        "--kafka-addr",
        "internal://0.0.0.0:9092",
        "--advertise-kafka-addr",
        "internal://${HOST}:9092",
    ]
    .map(String::from)
    .to_vec();
    s.ready_within = Duration::from_mins(1);
    s
}

/// Where [`bridge`] reads its config file.
pub const BRIDGE_CONFIG_PATH: &str = "/bridge.json";
/// The bridge's admin port: `/metrics` and `/ready`.
pub const BRIDGE_ADMIN_PORT: u16 = 9092;

/// The capture bridge (`cargo xtask images bridge`), alias `bridge`, taking
/// capture streams on 9090, reading `config` (the JSON
/// file of `docs/specs/P09-capture-bridge/contracts.md`), with its spool
/// and claim checks in the network's `bridge` volume so a killed bridge
/// finds them when started again. Ready when admin `/ready` answers.
#[must_use]
pub fn bridge(config: &str) -> Service {
    let config = listening_on_the_network(config);
    let mut s = Service::new(
        "tpx-bridge",
        "dev",
        "bridge",
        9090,
        Ready::HttpOn(BRIDGE_ADMIN_PORT, "/ready"),
    )
    .with_volume("bridge", "/var/lib/tpx-bridge")
    .with_file(BRIDGE_CONFIG_PATH, config.as_bytes());
    s.extra_ports.push(BRIDGE_ADMIN_PORT);
    s.cmd = vec!["--config".into(), BRIDGE_CONFIG_PATH.into()];
    s
}

/// The bridge's capture listener defaults to loopback (P14), but here Envoy
/// is another container: listen on every interface unless the test's
/// config says otherwise.
fn listening_on_the_network(config: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(config) {
        Ok(serde_json::Value::Object(mut m)) => {
            m.entry("mirror_listen")
                .or_insert_with(|| "0.0.0.0:9090".into());
            serde_json::Value::Object(m).to_string()
        }
        _ => config.to_owned(),
    }
}

/// Where the replayer's job config is copied (`cargo xtask images
/// replay` builds the image, P10).
pub const REPLAY_CONFIG_PATH: &str = "/etc/tpx/replay.json";

/// The replayer, a job that runs to its stop position and exits. It
/// mounts the bridge's volume, so it reads the claim-checked objects the
/// bridge on the same network wrote (`file:///var/lib/tpx-bridge/...`).
/// Add the job's secret files with [`Service::with_file`] under
/// `/etc/tpx/`.
#[must_use]
pub fn replay(config: &str) -> Service {
    let mut s = Service::new("tpx-replay", "dev", "replay", 0, Ready::Exits)
        .with_volume("bridge", "/var/lib/tpx-bridge")
        .with_file(REPLAY_CONFIG_PATH, config.as_bytes());
    s.cmd = vec!["--config".into(), REPLAY_CONFIG_PATH.into()];
    s
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
