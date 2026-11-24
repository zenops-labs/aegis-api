//! Integration tests that need a running `aegis-shipment`.
//!
//! **Dependency: a `aegis-shipment` gRPC server reachable at `SHIPMENT_GRPC_ENDPOINT`.**
//! At the time of writing no such server exists in this environment, so **none of
//! these tests has been executed.** They are written and labelled rather than
//! deleted, and they are not counted as evidence of anything.
//!
//! Run them with:
//!
//! ```text
//! SHIPMENT_GRPC_ENDPOINT=http://127.0.0.1:50051 \
//!   cargo test --test integration_shipment -- --ignored --test-threads=1
//! ```
//!
//! They are `#[ignore]`d so that a plain `cargo test` does not fail on a missing
//! dependency and does not tempt anyone to weaken them until they pass. A test
//! that silently skips is a test nobody runs; a test that is explicitly ignored
//! and named in the report is honest about what is unproven.
//!
//! What they would prove, if they ran:
//!
//! - create is idempotent on `Idempotency-Key` across two requests;
//! - the requested status is forwarded verbatim and the domain service's
//!   rejection is rendered as 409 with its own reason;
//! - the deadline is propagated, so a slow domain service yields 504 rather than
//!   an unbounded wait;
//! - the trace id in the inbound `traceparent` appears in what the domain service
//!   receives.

use std::sync::Arc;
use std::time::Duration;

use aegis_api::clock::ManualClock;
use aegis_api::config::{JwtAlgorithm, JwtConfig, JwtKey};
use aegis_api::jwt::{Audience, Claims, JwtValidator};
use aegis_api::routes::{AppState, router};
use aegis_api::trace::request_id_layer;
use aegis_api::upstream::ShipmentClient;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

const ISSUER: &str = "https://issuer.aegis.test";
const AUDIENCE: &str = "aegis-api";
const SECRET: &[u8] = b"aegis-test-only-hmac-secret-not-used-anywhere-real-0123456789";
const NOW: i64 = 1_800_000_000;

fn endpoint() -> String {
    std::env::var("SHIPMENT_GRPC_ENDPOINT")
        .expect("this suite needs SHIPMENT_GRPC_ENDPOINT pointing at a running aegis-shipment")
}

fn token() -> String {
    let claims: Claims = Claims {
        sub: "integration".to_string(),
        iss: Some(ISSUER.to_string()),
        aud: Some(Audience::One(AUDIENCE.to_string())),
        exp: Some(NOW + 300),
        nbf: Some(NOW - 300),
    };
    let key: jsonwebtoken::EncodingKey =
        jsonwebtoken::EncodingKey::from_secret(SECRET).expect("hmac key");
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &key,
    )
    .expect("sign")
}

fn app(deadline_ms: u64) -> Router {
    let config: JwtConfig = JwtConfig {
        algorithm: JwtAlgorithm::Hs256,
        key: JwtKey::HmacSecret(SECRET.to_vec()),
        issuer: ISSUER.to_string(),
        audience: AUDIENCE.to_string(),
        leeway_secs: 0,
    };
    let validator: Arc<JwtValidator> = Arc::new(JwtValidator::new(&config).expect("validator"));
    let client: ShipmentClient = ShipmentClient::lazy(&endpoint()).expect("client");
    let state: Arc<AppState> = Arc::new(AppState::new(
        validator,
        Arc::new(ManualClock::new(NOW)),
        client,
        Duration::from_millis(deadline_ms),
    ));
    router(state).layer(axum::middleware::from_fn(request_id_layer))
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.oneshot(request).await.expect("answer");
    let status: StatusCode = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let text: String = String::from_utf8(bytes.to_vec()).expect("utf-8");
    (status, text)
}

#[tokio::test]
#[ignore = "needs a running aegis-shipment: not executed for AEGIS-054"]
async fn create_is_idempotent_on_the_idempotency_key() {
    let token: String = token();
    let make = || {
        Request::builder()
            .method("POST")
            .uri("/v1/shipments")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("idempotency-key", "integration-key-1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"origin":"LHR","destination":"JFK"}"#))
            .expect("request")
    };

    let (first_status, first_body) = send(app(1500), make()).await;
    assert_eq!(first_status, StatusCode::CREATED);

    let (second_status, second_body) = send(app(1500), make()).await;
    assert_eq!(
        second_status,
        StatusCode::OK,
        "a replay must be 200, not a second creation"
    );

    let a: serde_json::Value = serde_json::from_str(&first_body).expect("JSON");
    let b: serde_json::Value = serde_json::from_str(&second_body).expect("JSON");
    assert_eq!(
        a["id"], b["id"],
        "the same key must return the same shipment"
    );
}

#[tokio::test]
#[ignore = "needs a running aegis-shipment: not executed for AEGIS-054"]
async fn an_illegal_transition_is_rendered_as_409_with_the_domain_reason() {
    // Created -> Delivered is the smallest likely-illegal transition. The edge
    // must not decide this; it relays whatever the domain service says.
    let token: String = token();
    let create = Request::builder()
        .method("POST")
        .uri("/v1/shipments")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("idempotency-key", "integration-key-2")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"origin":"LHR","destination":"JFK"}"#))
        .expect("request");
    let (status, body) = send(app(1500), create).await;
    assert_eq!(status, StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    let id: &str = json["id"].as_str().expect("id");

    let advance = Request::builder()
        .method("PATCH")
        .uri(format!("/v1/shipments/{id}/status"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("idempotency-key", "integration-key-3")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"status":"delivered"}"#))
        .expect("request");

    let (status, body) = send(app(1500), advance).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(json["code"], "conflict");
    assert!(!json["message"].as_str().unwrap_or_default().is_empty());
}

#[tokio::test]
#[ignore = "needs a running aegis-shipment: not executed for AEGIS-054"]
async fn a_tiny_deadline_yields_504_not_an_unbounded_wait() {
    // With a 1 ms budget the call must fail as a timeout, never hang.
    let request = Request::builder()
        .uri("/v1/shipments/00000000-0000-0000-0000-000000000000")
        .header(header::AUTHORIZATION, format!("Bearer {}", token()))
        .body(Body::empty())
        .expect("request");

    let (status, body) = send(app(1), request).await;
    assert!(
        status == StatusCode::GATEWAY_TIMEOUT || status == StatusCode::NOT_FOUND,
        "a 1 ms deadline must resolve to 504 (or 404 if it won the race), got {status}: {body}"
    );
}

#[tokio::test]
#[ignore = "needs a running aegis-shipment: not executed for AEGIS-054"]
async fn the_inbound_trace_id_reaches_the_domain_service() {
    // Proving this needs a way to observe what the domain service received, which
    // means either its logs or a test double. Neither exists yet, so this test
    // states the requirement and fails until one does rather than asserting a
    // weaker property and calling it proof.
    panic!(
        "not automatable yet: aegis-shipment must expose a way to observe the \
         traceparent it received. Remove this panic when it does."
    );
}
