//! Starting a [`Service`] on a private Docker network and waiting until it
//! answers, through the `docker` CLI. Each test makes its own [`Network`], so
//! tests run in parallel without sharing state. A [`Running`] container is
//! removed when it drops, and its network after it.
//!
//! Tier 1 drives every call through a stand-in `docker` script
//! ([`Network::create_with`]); the Docker tiers run the real one.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::services::Service;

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

    /// Kill the container with `SIGKILL`, as a crash would. Its volumes
    /// stay, so [`Running::restart`] finds them.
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

    /// Take the container off its network, so nothing reaches it and
    /// nothing it was sent arrives, unlike `docker pause`, which leaves the
    /// kernel taking bytes for it.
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

    async fn ready(&self) -> Result<(), String> {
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
    for p in std::iter::once(service.port).chain(service.extra_ports.iter().copied()) {
        args.extend(["-p".into(), format!("127.0.0.1::{p}")]);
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
    // A private directory: a file may carry a test credential.
    let dir = tempfile::tempdir().map_err(|e| format!("temp dir: {e}"))?;
    for (i, (path, bytes)) in running.service.files.iter().enumerate() {
        let tmp = dir.path().join(format!("{}-{i}", running.host));
        std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let copied = docker(
            &running.program,
            &[
                "cp".into(),
                tmp.display().to_string(),
                format!("{}:{path}", running.id),
            ],
        )
        .await;
        let _ = std::fs::remove_file(&tmp);
        copied?;
    }
    running.verb("start").await?;
    running.ready().await?;
    Ok(running)
}

/// Call `probe` every `step` until it succeeds or `within` has passed.
///
/// # Errors
///
/// The last failure, once `within` has passed.
pub async fn wait_until<F, Fut>(
    mut probe: F,
    within: Duration,
    step: Duration,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let mut waited = Duration::ZERO;
    loop {
        let last = match probe().await {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if waited >= within {
            return Err(format!("not ready after {within:?}: {last}"));
        }
        tokio::time::sleep(step).await;
        waited += step;
    }
}

/// Poll `url` until it answers 2xx, with a placeholder bearer key when
/// `bearer` is set.
///
/// # Errors
///
/// No 2xx within `within`.
pub async fn wait_http(url: &str, within: Duration, bearer: bool) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| e.to_string())?;
    let probe = || {
        let mut req = client.get(url);
        if bearer {
            req = req.bearer_auth("readiness");
        }
        async move {
            match req.send().await {
                Ok(r) if r.status().is_success() => Ok(()),
                Ok(r) => Err(format!("status {}", r.status())),
                Err(e) => Err(e.to_string()),
            }
        }
    };
    wait_until(probe, within, Duration::from_millis(100))
        .await
        .map_err(|e| format!("{url}: {e}"))
}

#[cfg(test)]
#[path = "containers_tests.rs"]
mod tests;
