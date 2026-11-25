//! The `aegis-api` binary: configuration, telemetry, the gRPC channel, the router.
//!
//! Nothing here can mint a token. The fixture generator is a separate binary
//! (`aegis-token-fixture`) that shares no listener with this one.

use std::sync::Arc;
use std::time::Duration;

use aegis_api::clock::SystemClock;
use aegis_api::config::Config;
use aegis_api::jwt::JwtValidator;
use aegis_api::routes::{AppState, router};
use aegis_api::trace::request_id_layer;
use aegis_api::upstream::ShipmentClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // JSON logs with a stable field name for the trace id, so a log query and a
    // trace query agree on the identifier. The OTLP exporter is installed only
    // when OTEL_EXPORTER_OTLP_ENDPOINT is set, so a local run without a
    // collector behaves exactly as before.
    let telemetry = aegis_api::telemetry::Telemetry::init("aegis-api")?;

    let config: Config = Config::from_env()?;
    let validator: Arc<JwtValidator> = Arc::new(JwtValidator::new(&config.jwt)?);

    let client: ShipmentClient = ShipmentClient::lazy(&config.shipment_grpc_endpoint)?;

    let state: Arc<AppState> = Arc::new(AppState::new(
        validator,
        Arc::new(SystemClock),
        client,
        Duration::from_millis(config.upstream_deadline_ms),
    ));

    let app = router(state).layer(axum::middleware::from_fn(request_id_layer));

    let listener: tokio::net::TcpListener =
        tokio::net::TcpListener::bind(config.listen_addr).await?;
    tracing::info!(
        addr = %config.listen_addr,
        upstream = %config.shipment_grpc_endpoint,
        algorithm = ?config.jwt.algorithm,
        "aegis-api listening"
    );

    // Graceful shutdown: stop accepting, let in-flight requests finish. The 20 s
    // grace in DATA_AND_MESSAGING.md is enforced by the platform; this side just
    // stops accepting promptly.
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    // Drain in-flight requests first (above), then flush buffered spans. Doing
    // this in the other order would truncate the traces of the very requests
    // that were still running.
    telemetry.shutdown();
    tracing::info!("aegis-api stopped");

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "failed to install the ctrl-c handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "failed to install the SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }

    tracing::info!("shutdown signal received; draining");
}
