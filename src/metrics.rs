//! Application metrics.
//!
//! The `/metrics` endpoint used to return 501. That was honest, but it left every
//! Prometheus alert in `aegis-gitops` that references request rate evaluating an
//! empty series, so those alerts could never fire. An alert that cannot fire is
//! documentation, not a control.
//!
//! Two families, deliberately small:
//!
//! - `aegis_api_requests_total{method,status}` -- a counter, so `rate()` works.
//! - `aegis_api_request_duration_seconds{method}` -- a histogram, so p95 and p99
//!   are computable rather than guessed at.
//!
//! Labels are the HTTP method and the status code, never the path. A path label
//! on an unbounded route is a cardinality explosion, and `/v1/shipments/{uuid}`
//! would create one series per shipment.

use std::sync::OnceLock;
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use prometheus::{
    Encoder, HistogramVec, IntCounterVec, Opts, Registry, TextEncoder,
};

/// The process-wide registry. Built once; a second build would panic on
/// duplicate registration, and panicking in a request path is not acceptable.
static REGISTRY: OnceLock<Metrics> = OnceLock::new();

pub struct Metrics {
    registry: Registry,
    requests: IntCounterVec,
    duration: HistogramVec,
}

impl Metrics {
    fn build() -> Self {
        let registry: Registry = Registry::new();

        let requests: IntCounterVec = IntCounterVec::new(
            Opts::new(
                "aegis_api_requests_total",
                "HTTP requests handled by the edge, by method and status code.",
            ),
            &["method", "status"],
        )
        .expect("metric definition is static and valid");

        let duration: HistogramVec = HistogramVec::new(
            prometheus::HistogramOpts::new(
                "aegis_api_request_duration_seconds",
                "End-to-end request duration at the edge, including the upstream call.",
            )
            // Buckets chosen around the SLO in docs/sre/SLO.md rather than the
            // library defaults, so p95 and p99 land inside a bucket instead of
            // being interpolated across a gap. 200ms is the SLO boundary.
            .buckets(vec![
                0.005, 0.010, 0.025, 0.050, 0.100, 0.200, 0.500, 1.000, 2.000,
            ]),
            &["method"],
        )
        .expect("metric definition is static and valid");

        registry
            .register(Box::new(requests.clone()))
            .expect("registering a new collector cannot collide");
        registry
            .register(Box::new(duration.clone()))
            .expect("registering a new collector cannot collide");

        Self {
            registry,
            requests,
            duration,
        }
    }

    pub fn global() -> &'static Metrics {
        REGISTRY.get_or_init(Metrics::build)
    }

    /// Render every family in the Prometheus text exposition format.
    pub fn render(&self) -> Result<String, prometheus::Error> {
        let mut buffer: Vec<u8> = Vec::new();
        let encoder: TextEncoder = TextEncoder::new();
        encoder.encode(&self.registry.gather(), &mut buffer)?;
        Ok(String::from_utf8_lossy(&buffer).into_owned())
    }
}

/// Record one request. `status` is the final status after every layer ran, which
/// is why this wraps the router rather than sitting inside a handler: a rejection
/// from an extractor is still a request the operator needs to count.
pub async fn record(State(metrics): State<&'static Metrics>, request: Request, next: Next) -> Response {
    let method: String = request.method().to_string();
    let started: Instant = Instant::now();

    let response: Response = next.run(request).await;

    let status: StatusCode = response.status();
    metrics
        .requests
        .with_label_values(&[method.as_str(), status.as_str()])
        .inc();
    metrics
        .duration
        .with_label_values(&[method.as_str()])
        .observe(started.elapsed().as_secs_f64());

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_both_families_with_the_documented_names() {
        let metrics: Metrics = Metrics::build();
        metrics
            .requests
            .with_label_values(&["GET", "200"])
            .inc();
        metrics
            .duration
            .with_label_values(&["GET"])
            .observe(0.05);

        let text: String = metrics.render().expect("render must not fail");

        assert!(text.contains("aegis_api_requests_total"), "{text}");
        assert!(text.contains("aegis_api_request_duration_seconds"), "{text}");
        assert!(text.contains("method=\"GET\""), "{text}");
        assert!(text.contains("status=\"200\""), "{text}");
    }

    #[test]
    fn an_empty_registry_still_renders_valid_exposition_text() {
        // Prometheus scrapes a fresh pod before it has served anything. The
        // endpoint must return 200 with a well-formed body, not an error, or the
        // first scrape is recorded as a failed target.
        let metrics: Metrics = Metrics::build();
        let text: String = metrics.render().expect("render must not fail");
        assert!(text.is_empty() || text.starts_with('#') || text.contains("aegis_api"), "{text}");
    }
}
