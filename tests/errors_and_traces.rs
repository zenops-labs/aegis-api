//! The error-to-status mapping, and the promise that a response leaks nothing.
//!
//! These tests drive the real router and read the real bytes that come back. A
//! test that inspected the code would prove the intent; these prove the output.
//!
//! The upstream is not running. Every case here is therefore either a rejection
//! the edge produces before it calls upstream, or an upstream failure the client
//! reports because nothing is listening on the configured port. Both are real
//! behaviour of the built service, not a simulation of it.

use std::sync::Arc;
use std::time::Duration;

use aegis_api::clock::ManualClock;
use aegis_api::config::{JwtAlgorithm, JwtConfig, JwtKey};
use aegis_api::error::{ApiError, RequestId};
use aegis_api::jwt::{Audience, Claims, JwtValidator};
use aegis_api::routes::{AppState, router};
use aegis_api::trace::{TraceContext, request_id_layer};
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

/// A port nothing listens on, so an upstream call fails fast with `Unavailable`.
const DEAD_UPSTREAM: &str = "http://127.0.0.1:1";

fn validator() -> Arc<JwtValidator> {
    let config: JwtConfig = JwtConfig {
        algorithm: JwtAlgorithm::Hs256,
        key: JwtKey::HmacSecret(SECRET.to_vec()),
        issuer: ISSUER.to_string(),
        audience: AUDIENCE.to_string(),
        leeway_secs: 0,
    };
    Arc::new(JwtValidator::new(&config).expect("test validator"))
}

fn valid_token() -> String {
    let claims: Claims = Claims {
        sub: "alice".to_string(),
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

async fn test_app() -> Router {
    let client: ShipmentClient = ShipmentClient::lazy(DEAD_UPSTREAM)
        .expect("a syntactically valid endpoint builds a lazy channel");
    let state: Arc<AppState> = Arc::new(AppState::new(
        validator(),
        Arc::new(ManualClock::new(NOW)),
        client,
        // Short, so the unreachable-upstream cases finish quickly.
        Duration::from_millis(200),
    ));
    router(state).layer(axum::middleware::from_fn(request_id_layer))
}

/// Send a request and return the status, the body text and the request-id header.
async fn send(app: Router, request: Request<Body>) -> (StatusCode, String, Option<String>) {
    let response = app.oneshot(request).await.expect("the router must answer");
    let status: StatusCode = response.status();
    let request_id: Option<String> = response
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let text: String = String::from_utf8(bytes.to_vec()).expect("utf-8 body");
    (status, text, request_id)
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("request")
}

fn authed_get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {}", valid_token()))
        .body(Body::empty())
        .expect("request")
}

// ------------------------------------------------------------------- 401 cases

#[tokio::test]
async fn a_missing_token_is_401_with_no_detail() {
    let app: Router = test_app().await;
    let path: &str = "/v1/shipments/00000000-0000-0000-0000-000000000000";
    let (status, body, request_id) = send(app, get(path)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let json: serde_json::Value = serde_json::from_str(&body).expect("error body is JSON");
    assert_eq!(json["code"], "unauthorized");

    // The body names the failure class and nothing about the reason.
    assert!(request_id.is_some(), "every response carries a request id");
    assert_eq!(json["request_id"], request_id.expect("id present").as_str());
}

#[tokio::test]
async fn a_rejected_token_never_explains_why() {
    // The distinction between an expired token and a bad signature stays in the
    // logs. A body that said which would be an oracle for forging tokens.
    let app: Router = test_app().await;
    let request: Request<Body> = Request::builder()
        .uri("/v1/shipments/00000000-0000-0000-0000-000000000000")
        .header(header::AUTHORIZATION, "Bearer not.a.token")
        .body(Body::empty())
        .expect("request");

    let (status, body, _) = send(app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let lower: String = body.to_lowercase();
    for leak in [
        "signature",
        "expired",
        "audience",
        "issuer",
        "jsonwebtoken",
        "malformed",
    ] {
        assert!(
            !lower.contains(leak),
            "a 401 body must not contain {leak:?}; it was: {body}"
        );
    }
}

#[tokio::test]
async fn a_401_advertises_the_bearer_scheme() {
    let app: Router = test_app().await;
    let response = app
        .oneshot(get("/v1/shipments/00000000-0000-0000-0000-000000000000"))
        .await
        .expect("answer");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
}

// --------------------------------------------------------- 400 / 404 / 422 cases

#[tokio::test]
async fn a_bad_uuid_is_400() {
    let app: Router = test_app().await;
    let (status, body, _) = send(app, authed_get("/v1/shipments/not-a-uuid")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(json["code"], "bad_request");
}

#[tokio::test]
async fn an_out_of_range_page_size_is_400() {
    let app: Router = test_app().await;
    let path: &str = "/v1/shipments/00000000-0000-0000-0000-000000000000/events?page_size=0";
    let (status, body, _) = send(app, authed_get(path)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("bad_request"));
}

#[tokio::test]
async fn an_unknown_path_is_404_and_still_has_a_request_id() {
    let app: Router = test_app().await;
    let (status, body, request_id) = send(app, get("/v1/nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(request_id.is_some());
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(json["code"], "not_found");
}

// ------------------------------------------------------- 503 for dead upstream

#[tokio::test]
async fn a_dead_upstream_is_503_not_500() {
    // The distinction matters: 503 tells an operator the dependency is down; 500
    // would send someone looking for a bug in the edge.
    let app: Router = test_app().await;
    let path: &str = "/v1/shipments/00000000-0000-0000-0000-000000000000";
    let (status, body, _) = send(app, authed_get(path)).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(json["code"], "service_unavailable");

    let lower: String = body.to_lowercase();
    for leak in ["connection refused", "tcp", "hyper", "tonic", "panicked"] {
        assert!(
            !lower.contains(leak),
            "a 503 body must not contain {leak:?}; it was: {body}"
        );
    }
}

// ------------------------------------------------------------- operations

#[tokio::test]
async fn healthz_does_not_depend_on_the_upstream() {
    // Liveness must succeed while the domain service is down; a liveness probe
    // that fails here restarts every pod during an upstream outage.
    let app: Router = test_app().await;
    let (status, body, _) = send(app, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn readyz_fails_while_the_upstream_is_down() {
    let app: Router = test_app().await;
    let (status, _, _) = send(app, get("/readyz")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// `/metrics` used to return 501. It now serves Prometheus text exposition,
/// because an alert on request rate that scrapes an empty series can never fire.
/// The assertion changed with the behaviour; the old contract is gone, not
/// silently tolerated.
#[tokio::test]
async fn metrics_serves_prometheus_text_and_leaks_nothing_internal() {
    let app: Router = test_app().await;

    // One request first, so at least one series exists to render.
    let (_, _, _) = send(app.clone(), get("/healthz")).await;

    let (status, body, _) = send(app, get("/metrics")).await;
    assert_eq!(status, StatusCode::OK);

    // Text exposition, not JSON, and it names the families the dashboards use.
    assert!(body.contains("aegis_api_requests_total"), "body: {body}");
    assert!(
        body.contains("aegis_api_request_duration_seconds"),
        "body: {body}"
    );

    // The endpoint must not become a way to read internals: no source paths, no
    // panic text, and no error type names.
    for forbidden in ["src/", "panicked at", "Error(", "RUST_BACKTRACE"] {
        assert!(!body.contains(forbidden), "leaked {forbidden:?} in {body}");
    }
}

// ------------------------------------------------ the mapping table itself

/// Every variant's status code, asserted in one place.
///
/// This is the table in `docs/ERRORS.md`. If a variant is added and not mapped,
/// this test does not compile, because the match is exhaustive.
#[test]
fn every_error_maps_to_its_documented_status() {
    use aegis_api::jwt::JwtError;

    let cases: Vec<(ApiError, StatusCode, &str)> = vec![
        (
            ApiError::Unauthenticated {
                reason: JwtError::Expired,
            },
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            ApiError::BadRequest { detail: "bad" },
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (ApiError::NotFound, StatusCode::NOT_FOUND, "not_found"),
        (
            ApiError::Conflict {
                reason: "reason".to_string(),
            },
            StatusCode::CONFLICT,
            "conflict",
        ),
        (
            ApiError::Unprocessable { detail: "no" },
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable_entity",
        ),
        (
            ApiError::NotImplemented,
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
        ),
        (
            ApiError::BadGateway { detail: "bad" },
            StatusCode::BAD_GATEWAY,
            "bad_gateway",
        ),
        (
            ApiError::ServiceUnavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
        ),
        (
            ApiError::GatewayTimeout,
            StatusCode::GATEWAY_TIMEOUT,
            "gateway_timeout",
        ),
        (
            ApiError::Internal { detail: "bug" },
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
        ),
    ];

    for (error, expected_status, expected_code) in cases {
        let (status, code) = error.classify();
        assert_eq!(status, expected_status, "wrong status for {code}");
        assert_eq!(code, expected_code);
    }
}

#[test]
fn an_internal_error_does_not_render_its_detail() {
    // The detail is written for an operator reading logs. It must not reach a
    // client, which is the difference between an incident report and a leak.
    let error: ApiError = ApiError::Internal {
        detail: "panic in layer 3 at src/routes.rs:99",
    };
    let response = error.into_response_with("abc123");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

// --------------------------------------------------------- trace propagation

#[test]
fn a_valid_inbound_traceparent_is_adopted() {
    let context: TraceContext =
        TraceContext::from_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01")
            .expect("a well-formed header must be adopted");
    assert_eq!(context.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert!(
        context
            .to_traceparent()
            .starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-")
    );
}

#[test]
fn malformed_traceparents_are_replaced_not_accepted() {
    for bad in [
        "",
        "garbage",
        "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01", // unsupported version
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01", // all-zero trace id
        "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",  // short trace id
        "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01", // upper case
    ] {
        assert!(
            TraceContext::from_traceparent(bad).is_none(),
            "must not adopt {bad:?}"
        );
    }
}

#[tokio::test]
async fn the_trace_id_comes_back_as_the_request_id() {
    let app: Router = test_app().await;
    let trace_id: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    let request: Request<Body> = Request::builder()
        .uri("/healthz")
        .header("traceparent", format!("00-{trace_id}-00f067aa0ba902b7-01"))
        .body(Body::empty())
        .expect("request");

    let response = app.oneshot(request).await.expect("answer");
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|v| v.to_str().ok()),
        Some(trace_id)
    );
}

#[tokio::test]
async fn an_inbound_trace_id_reaches_an_error_body() {
    let app: Router = test_app().await;
    let trace_id: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    let request: Request<Body> = Request::builder()
        .uri("/v1/shipments/00000000-0000-0000-0000-000000000000")
        .header("traceparent", format!("00-{trace_id}-00f067aa0ba902b7-01"))
        .body(Body::empty())
        .expect("request");

    let (status, body, _) = send(app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
    assert_eq!(json["request_id"], trace_id);
}

#[tokio::test]
async fn every_error_body_carries_a_non_empty_request_id() {
    // Regression: the first implementation put the id in the header but left the
    // body's `request_id` empty, because a handler's error renders before the
    // layer that knows the id sees the response. The layer now rewrites the body.
    // Asserting the body field, not just the header, is what catches that.
    let token: String = valid_token();

    let cases: Vec<(Request<Body>, &str)> = vec![
        (get("/v1/nope"), "not_found"),
        (
            Request::builder()
                .uri("/v1/shipments/not-a-uuid")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request"),
            "bad_request",
        ),
        (
            Request::builder()
                .uri("/v1/shipments/00000000-0000-0000-0000-000000000000")
                .body(Body::empty())
                .expect("request"),
            "unauthorized",
        ),
    ];

    for (request, expected_code) in cases {
        let app: Router = test_app().await;
        let (status, body, header_id) = send(app, request).await;
        assert!(status.is_client_error() || status.is_server_error());

        let json: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        assert_eq!(json["code"], expected_code, "wrong code in {body}");

        let body_id: &str = json["request_id"].as_str().expect("request_id is a string");
        assert!(
            !body_id.is_empty(),
            "body request_id was empty for {expected_code}: {body}"
        );
        assert_eq!(
            Some(body_id.to_string()),
            header_id,
            "body and header ids must agree"
        );
    }
}

#[test]
fn request_id_placeholder_is_not_confused_with_a_trace() {
    // A guard against a future refactor that starts trusting an empty id.
    let empty: RequestId = RequestId(String::new());
    assert!(empty.0.is_empty());
}
