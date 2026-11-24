//! The access-log receiver (ADR 0019): Envoy's `http_grpc` access log,
//! filtered in Envoy to captured routes, reduced to request id, status and
//! route. Nothing else in an entry is read, so nothing else can reach a
//! record.

use std::sync::Arc;

use envoy_types::pb::envoy::data::accesslog::v3::HttpAccessLogEntry;
use envoy_types::pb::envoy::service::accesslog::v3::access_log_service_server::{
    AccessLogService, AccessLogServiceServer,
};
use envoy_types::pb::envoy::service::accesslog::v3::stream_access_logs_message::LogEntries;
use envoy_types::pb::envoy::service::accesslog::v3::{
    StreamAccessLogsMessage, StreamAccessLogsResponse,
};
use tokio::sync::mpsc;
use tpx_core::Route;

use crate::join::Outcome;
use crate::metrics::Metrics;
use crate::mirror::ROUTE;
use crate::pipeline::Event;

/// The outcome in one entry; `None` without a request id.
#[must_use]
pub fn outcome(e: &HttpAccessLogEntry) -> Option<Outcome> {
    let req = e.request.as_ref()?;
    if req.request_id.is_empty() {
        return None;
    }
    let status = e
        .response
        .as_ref()
        .and_then(|r| r.response_code)
        .and_then(|c| u16::try_from(c.value).ok())
        .unwrap_or(0);
    let route = req
        .request_headers
        .get(ROUTE)
        .and_then(|r| Route::parse(r))
        .filter(|r| r.is_captured());
    Some(Outcome {
        request_id: req.request_id.clone(),
        status,
        route,
    })
}

/// Every HTTP outcome in one stream message.
#[must_use]
pub fn outcomes(m: &StreamAccessLogsMessage) -> Vec<Outcome> {
    match &m.log_entries {
        Some(LogEntries::HttpLogs(h)) => h.log_entry.iter().filter_map(outcome).collect(),
        _ => Vec::new(),
    }
}

/// The gRPC service.
#[derive(Debug, Clone)]
pub struct AccessLogs {
    /// To the join.
    pub events: mpsc::Sender<Event>,
    /// Counters.
    pub metrics: Arc<Metrics>,
}

impl AccessLogs {
    /// Count and forward the outcomes of one message.
    ///
    /// # Errors
    ///
    /// The join has stopped.
    pub async fn take(
        &self,
        m: &StreamAccessLogsMessage,
    ) -> Result<(), mpsc::error::SendError<Event>> {
        for o in outcomes(m) {
            let class = if o.succeeded() { "2xx" } else { "other" };
            let route = o.route.map_or("unknown", Route::as_str);
            self.metrics.inc(
                "tpx_bridge_outcomes_total",
                &[("route", route), ("class", class)],
            );
            self.events.send(Event::Outcome(o)).await?;
        }
        Ok(())
    }

    /// The tonic server for this service.
    #[must_use]
    pub fn server(self) -> AccessLogServiceServer<Self> {
        AccessLogServiceServer::new(self)
    }
}

#[tonic::async_trait]
impl AccessLogService for AccessLogs {
    async fn stream_access_logs(
        &self,
        request: tonic::Request<tonic::Streaming<StreamAccessLogsMessage>>,
    ) -> Result<tonic::Response<StreamAccessLogsResponse>, tonic::Status> {
        let mut stream = request.into_inner();
        while let Some(m) = stream.message().await? {
            if self.take(&m).await.is_err() {
                return Err(tonic::Status::unavailable("the bridge is shutting down"));
            }
        }
        Ok(tonic::Response::new(StreamAccessLogsResponse {}))
    }
}
