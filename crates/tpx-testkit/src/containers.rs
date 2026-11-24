//! Starting a [`Service`] on a private Docker network and waiting until it
//! answers. Each test makes its own network with [`network_name`], so tests
//! run in parallel without sharing state; containers are removed when their
//! [`Running`] drops.
//!
//! This module talks to Docker and is covered by the Docker tiers, not tier 1;
//! everything it decides is in [`crate::services`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use testcontainers::core::IntoContainerPort;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ContainerRequest, GenericImage, ImageExt};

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

/// A started, ready container.
#[derive(Debug)]
pub struct Running {
    /// What was started.
    pub service: Service,
    host: String,
    container: ContainerAsync<GenericImage>,
}

impl Running {
    /// `host:port` for other containers on the same network.
    #[must_use]
    pub fn internal_addr(&self) -> String {
        format!("{}:{}", self.host, self.service.port)
    }

    /// `http://127.0.0.1:<published port>` for the service port, from the
    /// host running the test.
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
        let p = self
            .container
            .get_host_port_ipv4(port.tcp())
            .await
            .map_err(|e| format!("{}: port {port}: {e}", self.host))?;
        Ok(format!("http://127.0.0.1:{p}"))
    }

    /// Everything the container wrote to stdout and stderr so far, for log
    /// scans and failure messages.
    ///
    /// # Errors
    ///
    /// Docker refused the logs.
    pub async fn logs(&self) -> Result<String, String> {
        let c = &self.container;
        let out = c.stdout_to_vec().await.map_err(|e| e.to_string())?;
        let err = c.stderr_to_vec().await.map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&[out, err].concat()).into_owned())
    }
}

/// Start `service` on `network` (created if missing) and wait until ready.
///
/// # Errors
///
/// The image is missing (build it with `cargo xtask images`), the container
/// does not start, or it is not ready in time; the message carries its logs.
pub async fn start(service: Service, network: &str) -> Result<Running, String> {
    let host = service.host_on(network);
    let container = request(&service, network).start().await.map_err(|e| {
        format!(
            "start {}:{} ({e}); is the image built? `cargo xtask images` lists them",
            service.image, service.tag
        )
    })?;
    let running = Running {
        service,
        host,
        container,
    };
    let (port, path) = running.service.ready_target();
    let url = format!("{}{path}", running.url_on(port).await?);
    let within = running.service.ready_within;
    if let Err(e) = wait_http(&url, within, running.service.ready_bearer).await {
        let logs = running.logs().await.unwrap_or_default();
        return Err(format!("{}: {e}\n--- logs ---\n{logs}", running.host));
    }
    Ok(running)
}

/// The container request for `service` on `network`: image, published
/// ports, name, environment, command and files.
pub fn request(service: &Service, network: &str) -> ContainerRequest<GenericImage> {
    let mut image =
        GenericImage::new(&service.image, &service.tag).with_exposed_port(service.port.tcp());
    for p in &service.extra_ports {
        image = image.with_exposed_port(p.tcp());
    }
    let mut req = image
        .with_network(network)
        .with_container_name(service.host_on(network));
    for (k, v) in &service.env {
        req = req.with_env_var(k, v);
    }
    if !service.cmd.is_empty() {
        req = req.with_cmd(service.cmd_on(network));
    }
    for (path, bytes) in &service.files {
        req = req.with_copy_to(path.clone(), bytes.clone());
    }
    req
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
mod tests {
    use super::*;

    use crate::services::{envoy, mock_tpuf, redpanda};
    use std::cell::Cell;

    #[test]
    fn the_request_carries_everything_the_service_declares() {
        let s = mock_tpuf().with_env("MOCK_LATENCY_MS", "5");
        let r = request(&s, "n1");
        assert_eq!(r.network().as_deref(), Some("n1"));
        assert_eq!(r.container_name().as_deref(), Some("n1-mock"));
        let env: Vec<_> = r
            .env_vars()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(env, [("MOCK_LATENCY_MS".to_owned(), "5".to_owned())]);
        assert_eq!(r.cmd().count(), 0);
        let e = request(&envoy("x: 1", 10000, None), "n1");
        assert_eq!(e.copy_to_sources().count(), 1);
        let rp = request(&redpanda(), "n2");
        assert!(rp.cmd().any(|a| a == "internal://n2-redpanda:9092"));
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_retries_until_the_probe_succeeds_or_time_runs_out() {
        let calls = Cell::new(0);
        let probe = || {
            calls.set(calls.get() + 1);
            let n = calls.get();
            async move {
                if n < 3 {
                    Err(format!("attempt {n}"))
                } else {
                    Ok(())
                }
            }
        };
        let step = Duration::from_millis(100);
        wait_until(probe, Duration::from_secs(1), step)
            .await
            .unwrap();
        assert_eq!(calls.get(), 3);
        let never = || async { Err::<(), _>("refused".to_owned()) };
        let err = wait_until(never, Duration::from_millis(250), step)
            .await
            .unwrap_err();
        assert!(err.contains("refused") && err.contains("250ms"), "{err}");
    }

    /// Port 1 refuses at once, so this needs no listener and no sleep.
    #[tokio::test]
    async fn http_readiness_gives_up_with_the_last_error() {
        let err = wait_http("http://127.0.0.1:1/ready", Duration::ZERO, true)
            .await
            .unwrap_err();
        assert!(
            err.starts_with("http://127.0.0.1:1/ready: not ready"),
            "{err}"
        );
        let err = wait_http("http://127.0.0.1:1/", Duration::ZERO, false)
            .await
            .unwrap_err();
        assert!(err.contains("not ready"), "{err}");
    }

    #[test]
    fn network_names_are_unique_and_docker_safe() {
        let a = network_name("p02 ac6/minifugu");
        let b = network_name("p02 ac6/minifugu");
        assert_ne!(a, b);
        assert!(a.starts_with("tpx-p02-ac6-minifugu-"), "{a}");
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }
}
