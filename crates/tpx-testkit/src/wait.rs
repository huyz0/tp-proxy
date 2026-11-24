//! Polling until something is ready: a probe, or an HTTP endpoint.

use std::time::Duration;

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
