//! Starting a [`Service`] on a private Docker network and waiting until it
//! answers, through the `docker` CLI. Each test makes its own [`Network`], so
//! tests run in parallel without sharing state. A [`Running`] container is
//! removed when it drops, and its network after it. Tier 1 drives every call
//! through a stand-in `docker` script ([`Network::create_with`]).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::services::{Ready, Service};
pub use crate::wait::{wait_http, wait_until};

/// A fresh network name for one test: `tpx-<test>-<pid>-<n>`.
#[must_use]
pub fn network_name(test: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let test: String = test
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("tpx-{test}-{}-{n}", std::process::id())
}

/// The `docker` command line: the program, then any leading arguments.
type Program = Vec<String>;

fn command(program: &[String]) -> std::process::Command {
    let (first, rest) = program
        .split_first()
        .map_or(("docker", &[][..]), |(f, r)| (f.as_str(), r));
    let mut c = std::process::Command::new(first);
    c.args(rest);
    c
}

/// Run `docker` with `args`, returning its trimmed stdout.
async fn docker(program: &[String], args: &[String]) -> Result<String, String> {
    let out = tokio::process::Command::from(command(program))
        .args(args)
        .output()
        .await
        .map_err(|e| format!("docker: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(format!(
            "docker {}: {}",
            args.first().map_or("", String::as_str),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Best-effort cleanup from `Drop`, which cannot be async.
fn docker_quietly(program: &[String], args: &[&str]) {
    let _ = command(program)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// A Docker network for one test, removed on drop.
#[derive(Debug)]
pub struct Network {
    name: String,
    program: Program,
}

impl Network {
    /// Create a network named by [`network_name`].
    ///
    /// # Errors
    ///
    /// Docker refused.
    pub async fn create(test: &str) -> Result<Self, String> {
        Self::create_with(test, &["docker"]).await
    }

    /// [`Network::create`] through another `docker` command line (a program
    /// and its leading arguments), which every container started on this
    /// network uses too.
    ///
    /// # Errors
    ///
    /// The program failed.
    pub async fn create_with(test: &str, program: &[&str]) -> Result<Self, String> {
        let name = network_name(test);
        let program: Program = program.iter().map(|&p| p.to_owned()).collect();
        docker(&program, &["network".into(), "create".into(), name.clone()]).await?;
        Ok(Self { name, program })
    }

    /// The network's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        docker_quietly(&self.program, &["network", "rm", &self.name]);
        // The named volumes services mounted on this network
        // (`Service::volumes`), found by their prefix.
        let filter = format!("name=^{}-", self.name);
        let listed = command(&self.program)
            .args(["volume", "ls", "-q", "--filter", &filter])
            .stderr(std::process::Stdio::null())
            .output();
        if let Ok(out) = listed {
            for v in String::from_utf8_lossy(&out.stdout).lines() {
                docker_quietly(&self.program, &["volume", "rm", "-f", v.trim()]);
            }
        }
    }
}

/// A started, ready container, removed on drop.
#[derive(Debug)]
pub struct Running {
    /// What was started.
    pub service: Service,
    host: String,
    id: String,
    network: String,
    program: Program,
}

impl Running {
    /// The container's id, for `docker inspect` and `docker stats`.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// `host:port` for other containers on the same network.
    #[must_use]
    pub fn internal_addr(&self) -> String {
        format!("{}:{}", self.host, self.service.port)
    }

    /// `http://127.0.0.1:<published port>` for the service port.
    ///
    /// # Errors
    ///
    /// Docker does not report the published port.
    pub async fn url(&self) -> Result<String, String> {
        self.url_on(self.service.port).await
    }

    /// The host URL for another published container port.
    ///
    /// # Errors
    ///
    /// The port is not published.
    pub async fn url_on(&self, port: u16) -> Result<String, String> {
        let args = ["port".into(), self.id.clone(), format!("{port}/tcp")];
        let out = docker(&self.program, &args).await?;
        let p = parse_port(&out).ok_or_else(|| format!("{}: port {port}: {out:?}", self.host))?;
        Ok(format!("http://127.0.0.1:{p}"))
    }

    /// Everything the container wrote to stdout and stderr so far.
    ///
    /// # Errors
    ///
    /// Docker refused the logs.
    pub async fn logs(&self) -> Result<String, String> {
        let out = tokio::process::Command::from(command(&self.program))
            .args(["logs", &self.id])
            .output()
            .await
            .map_err(|e| format!("docker logs: {e}"))?;
        Ok(String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
    }

    /// Run `args` inside the container, returning its trimmed stdout.
    ///
    /// # Errors
    ///
    /// The command failed; the message carries its stderr.
    pub async fn exec(&self, args: &[&str]) -> Result<String, String> {
        let mut all = vec!["exec".to_owned(), self.id.clone()];
        all.extend(args.iter().map(|&a| a.to_owned()));
        docker(&self.program, &all).await
    }

    /// Run one `docker <verb> <container>` call.
    async fn verb(&self, verb: &str) -> Result<String, String> {
        docker(&self.program, &[verb.to_owned(), self.id.clone()]).await
    }

    /// `SIGKILL`, as a crash; volumes stay for [`Running::restart`].
    ///
    /// # Errors
    ///
    /// Docker refused.
    pub async fn kill(&self) -> Result<(), String> {
        self.verb("kill").await.map(drop)
    }

    /// Start a stopped or killed container again and wait until it is ready.
    ///
    /// # Errors
    ///
    /// Docker refused, or it was not ready in time.
    pub async fn restart(&self) -> Result<(), String> {
        self.verb("start").await?;
        self.ready().await
    }

    /// Take the container off its network: unlike `docker pause`, nothing
    /// it was sent arrives.
    ///
    /// # Errors
    ///
    /// Docker refused.
    pub async fn disconnect(&self) -> Result<(), String> {
        let args = ["network", "disconnect", &self.network, &self.id].map(str::to_owned);
        docker(&self.program, &args).await.map(drop)
    }

    /// Put it back on its network under its name.
    ///
    /// # Errors
    ///
    /// Docker refused.
    pub async fn reconnect(&self) -> Result<(), String> {
        let args = ["network", "connect", &self.network, &self.id].map(str::to_owned);
        docker(&self.program, &args).await.map(drop)
    }

    /// Start a job and wait for it to exit, at most `within`: its exit
    /// status and everything it wrote. Starting it again runs the same
    /// command in the same filesystem, as a restarted job would.
    ///
    /// # Errors
    ///
    /// Docker refused, or the job did not exit in time (it is killed).
    pub async fn run_once(&self, within: Duration) -> Result<(i32, String), String> {
        self.verb("start").await?;
        let waited = tokio::time::timeout(within, self.verb("wait")).await;
        let Ok(code) = waited else {
            let _ = self.verb("kill").await;
            let logs = self.logs().await.unwrap_or_default();
            return Err(format!(
                "{}: still running after {within:?}\n{logs}",
                self.host
            ));
        };
        let code = code?;
        let code: i32 = code
            .trim()
            .parse()
            .map_err(|_| format!("docker wait: {code:?}"))?;
        Ok((code, self.logs().await?))
    }

    /// The contents of `path` inside the container, running or not.
    ///
    /// # Errors
    ///
    /// The file does not exist or Docker refused.
    pub async fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let dir = tempfile::tempdir().map_err(|e| format!("temp dir: {e}"))?;
        let to = dir.path().join("out");
        docker(
            &self.program,
            &[
                "cp".into(),
                format!("{}:{path}", self.id),
                to.display().to_string(),
            ],
        )
        .await?;
        std::fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))
    }

    async fn ready(&self) -> Result<(), String> {
        if self.service.ready == Ready::Exits {
            return Ok(());
        }
        let (port, path) = self.service.ready_target();
        let url = format!("{}{path}", self.url_on(port).await?);
        if let Err(e) = wait_http(&url, self.service.ready_within, self.service.ready_bearer).await
        {
            let logs = self.logs().await.unwrap_or_default();
            return Err(format!("{}: {e}\n--- logs ---\n{logs}", self.host));
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        docker_quietly(&self.program, &["rm", "-f", "-v", &self.id]);
    }
}

/// The `docker create` arguments for `service` on `network`: name, network,
/// every port published on a random loopback port, environment, image and
/// command.
#[must_use]
pub fn create_args(service: &Service, network: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "create".into(),
        "--name".into(),
        service.host_on(network),
        "--network".into(),
        network.into(),
    ];
    if service.ready != Ready::Exits {
        for p in std::iter::once(service.port).chain(service.extra_ports.iter().copied()) {
            args.extend(["-p".into(), format!("127.0.0.1::{p}")]);
        }
    }
    for n in &service.dns_names {
        args.extend(["--network-alias".into(), n.clone()]);
    }
    if let Some(c) = &service.cpuset {
        args.extend(["--cpuset-cpus".into(), c.clone()]);
    }
    for (k, v) in &service.env {
        args.extend(["-e".into(), format!("{k}={v}")]);
    }
    for (name, path) in &service.volumes {
        args.extend(["-v".into(), format!("{network}-{name}:{path}")]);
    }
    args.push(format!("{}:{}", service.image, service.tag));
    args.extend(service.cmd_on(network));
    args
}

/// The host port in `docker port` output, IPv4 first: `127.0.0.1:32768`.
#[must_use]
pub fn parse_port(out: &str) -> Option<u16> {
    out.lines()
        .find_map(|l| {
            l.strip_prefix("127.0.0.1:")
                .or_else(|| l.strip_prefix("0.0.0.0:"))
        })
        .and_then(|p| p.trim().parse().ok())
}

/// Start `service` on `network` and wait until ready.
///
/// # Errors
///
/// The image is missing (build it with `cargo xtask images`), the container
/// does not start, or it is not ready in time; the message carries its logs.
pub async fn start(service: Service, network: &Network) -> Result<Running, String> {
    let running = create(service, network).await?;
    running.verb("start").await?;
    running.ready().await?;
    Ok(running)
}

/// Create `service` on `network` with its files copied in, not started:
/// for a job ([`crate::services::Ready::Exits`]) run with
/// [`Running::run_once`].
///
/// # Errors
///
/// The image is missing, or a file could not be copied in.
pub async fn create(service: Service, network: &Network) -> Result<Running, String> {
    let host = service.host_on(network.name());
    let program = network.program.clone();
    let id = docker(&program, &create_args(&service, network.name()))
        .await
        .map_err(|e| format!("{e}; is the image built? `cargo xtask images` builds it"))?;
    let running = Running {
        service,
        host,
        id,
        network: network.name().to_owned(),
        program,
    };
    // One tree copied onto `/`, so directories need not exist in the image,
    // from a private directory: a file may carry a test credential.
    let dir = tempfile::tempdir().map_err(|e| format!("temp dir: {e}"))?;
    let root = dir.path().join("root");
    std::fs::create_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    for (path, bytes) in &running.service.files {
        let to = root.join(path.trim_start_matches('/'));
        let parent = to.parent().unwrap_or(&root);
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        std::fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let (from, to) = (format!("{}/.", root.display()), format!("{}:/", running.id));
    docker(&running.program, &["cp".into(), from, to]).await?;
    Ok(running)
}

#[cfg(test)]
#[path = "containers_tests.rs"]
mod tests;
