//! Telemetry: a tracing subscriber with an optional OTLP trace exporter.
//!
//! The edge already propagated W3C `traceparent` correctly and emitted no span.
//! That combination is worse than no tracing at all, because it looks like
//! tracing: a header went out, a downstream service produced a trace, and the
//! two were never connected. This module closes that gap.
//!
//! The exporter is optional by design. When `OTEL_EXPORTER_OTLP_ENDPOINT` is
//! unset the service logs exactly as before and exports nothing, which is what a
//! developer running the binary locally wants. When it is set, spans are batched
//! and shipped.
//!
//! `Telemetry::shutdown` must be called on SIGTERM. A batch exporter holds spans
//! in a buffer, and a process that exits without flushing loses them, so a trace
//! looks truncated rather than absent -- the hardest kind of missing data to
//! diagnose.

use opentelemetry::KeyValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Holds the provider so it can be shut down deliberately rather than dropped.
pub struct Telemetry {
    provider: Option<SdkTracerProvider>,
}

impl Telemetry {
    /// Install the global subscriber. Calling this twice returns an error from
    /// `try_init`, which is a programming error rather than a runtime condition.
    pub fn init(service_name: &str) -> Result<Telemetry, Box<dyn std::error::Error>> {
        let filter: EnvFilter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("info,aegis_api=debug"));

        let exporter_endpoint: Option<String> = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok();

        let (provider, tracer) = match exporter_endpoint {
            Some(endpoint) => {
                let exporter = opentelemetry_otlp::SpanExporter::builder()
                    .with_tonic()
                    .with_endpoint(endpoint)
                    .build()?;

                let provider: SdkTracerProvider = SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(
                        Resource::builder()
                            .with_service_name(service_name.to_owned())
                            .with_attribute(KeyValue::new(
                                "service.version",
                                env!("CARGO_PKG_VERSION"),
                            ))
                            .build(),
                    )
                    .build();

                let tracer = provider.tracer(service_name.to_owned());
                (Some(provider), Some(tracer))
            }
            None => (None, None),
        };

        let otel_layer = tracer.map(|tracer| tracing_opentelemetry::layer().with_tracer(tracer));

        tracing_subscriber::registry()
            .with(filter)
            .with(otel_layer)
            // `.with_current_span(true)` puts the active span's fields into every
            // log line, including the `trace_id` field the request span records.
            // Without it a log line and a trace are two unrelated records: the
            // trace id exists in Tempo and the log exists in Loki, and no query
            // can join them. That was the last gap in the ADR-0010 acceptance
            // test -- both signals present, neither linkable.
            //
            // `.with_span_list(false)`: the span list adds a nested array to
            // every line and Loki queries over it are awkward. The current
            // span's fields are what a trace-to-log lookup needs.
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .with_current_span(true)
                    .with_span_list(false),
            )
            .try_init()?;

        Ok(Telemetry { provider })
    }

    /// Flush buffered spans. Safe to call when no exporter is configured.
    pub fn shutdown(self) {
        if let Some(provider) = self.provider {
            // Failure here is logged rather than panicked on: a shutdown path
            // must not turn a clean exit into a crash.
            if let Err(error) = provider.shutdown() {
                tracing::error!(error = %error, "tracer provider did not shut down cleanly");
            }
        }
    }
}
