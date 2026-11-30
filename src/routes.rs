//! The REST surface, and the only place a request reaches the domain service.
//!
//! Each handler does the same four things, in the same order:
//!
//! 1. authenticate the bearer token (the extractor has already done this);
//! 2. take the request id and trace context out of the extensions;
//! 3. forward to `aegis-shipment` under the request's own remaining budget;
//! 4. render the answer, or the classified error.
//!
//! What no handler does is decide a domain question. `PATCH .../status` sends the
//! requested status and renders whatever comes back. There is no match on pairs of
//! statuses anywhere in this file, and adding one would be a boundary violation.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::get, routing::patch, routing::post};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::clock::Clock;
use crate::error::{ApiError, RequestId};
use crate::jwt::JwtValidator;
use crate::model::{
    AdvanceStatusRequest as AdvanceBody, CreateShipmentRequest as CreateBody, EventPage, Shipment,
    ShipmentEvent, ShipmentStatus, render_timestamp,
};
use crate::proto::{
    AdvanceStatusRequest, CreateShipmentRequest, GetShipmentRequest, ListEventsRequest,
};
use crate::trace::{REQUEST_ID_HEADER, TraceContext};
use crate::upstream::{Deadline, RequestBudget, ShipmentClient};

/// Maximum accepted `Idempotency-Key` length, matching the OpenAPI bound.
const MAX_IDEMPOTENCY_KEY_LEN: usize = 255;
/// Maximum accepted `origin`/`destination` length, matching the OpenAPI bound.
const MAX_PLACE_LEN: usize = 64;
/// Upper bound on `page_size`, matching the OpenAPI bound.
const MAX_PAGE_SIZE: u32 = 200;
const DEFAULT_PAGE_SIZE: u32 = 50;

/// Application state shared by every handler.
#[derive(Clone)]
pub struct AppState {
    validator: Arc<JwtValidator>,
    clock: Arc<dyn Clock>,
    /// One client behind a mutex because tonic's generated methods take
    /// `&mut self`. The channel multiplexes; the lock covers the call itself.
    client: Arc<Mutex<ShipmentClient>>,
    upstream_deadline: Duration,
}

impl AppState {
    pub fn new(
        validator: Arc<JwtValidator>,
        clock: Arc<dyn Clock>,
        client: ShipmentClient,
        upstream_deadline: Duration,
    ) -> Self {
        Self {
            validator,
            clock,
            client: Arc::new(Mutex::new(client)),
            upstream_deadline,
        }
    }
}

/// Authentication for every protected route, as middleware rather than a
/// per-handler extractor.
///
/// This placement is deliberate. An extractor only runs when a handler *asks* for
/// it, so a handler whose signature never mentions the principal is served
/// without any check — and nothing in the compiler or a route table would show
/// it. As a layer on the protected router, a route either has authentication or
/// is not registered.
async fn require_bearer_auth(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    let request_id: String = request
        .extensions()
        .get::<RequestId>()
        .map(|id| id.0.clone())
        .unwrap_or_default();

    let header: Option<&str> = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());

    let rejection = match JwtValidator::bearer_from_header(header) {
        Err(reason) => Some(ApiError::Unauthenticated { reason }),
        Ok(token) => match state
            .validator
            .validate_with_clock(token, state.clock.as_ref())
        {
            Err(reason) => Some(ApiError::Unauthenticated { reason }),
            // The principal is recorded for handlers that want the subject; the
            // rejection path never carries it.
            Ok(_principal) => None,
        },
    };

    match rejection {
        Some(error) => error.into_response_with(&request_id),
        None => next.run(request).await,
    }
}

/// The downstream `traceparent` for this request, if the layer ran.
/// The `traceparent` to send downstream.
///
/// Read from the **active OpenTelemetry span**, not from the inbound header.
/// Those two are different values and using the header broke correlation
/// outright: the edge started its own span, the inbound id was forwarded
/// unchanged, and aegis-shipment then continued the *client's* trace while the
/// edge's span lived in a different one. Two traces, one request, nothing joined.
///
/// Reading the active context means whatever span the edge actually created is
/// the parent of the downstream call, which is what makes one request one trace.
///
/// Falls back to the parsed context when no OTel span is active, so a build without
/// an exporter still propagates a header rather than losing it.
fn traceparent_of(trace: &TraceContext) -> String {
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    let span = tracing::Span::current();
    let context = span.context();
    let span_ref = context.span();
    let span_context = span_ref.span_context();

    if span_context.is_valid() {
        let flags: &str = if span_context.is_sampled() {
            "01"
        } else {
            "00"
        };
        format!(
            "00-{}-{}-{}",
            span_context.trace_id(),
            span_context.span_id(),
            flags
        )
    } else {
        trace.to_traceparent()
    }
}

fn require_idempotency_key(headers: &HeaderMap) -> Result<String, ApiError> {
    let value: &str = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::Unprocessable {
            detail: "the Idempotency-Key header is required",
        })?;

    let trimmed: &str = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::Unprocessable {
            detail: "the Idempotency-Key header must not be empty",
        });
    }
    if trimmed.len() > MAX_IDEMPOTENCY_KEY_LEN {
        return Err(ApiError::Unprocessable {
            detail: "the Idempotency-Key header is too long",
        });
    }
    Ok(trimmed.to_string())
}

fn validate_place(field: Place) -> Result<(), ApiError> {
    let trimmed: &str = field.value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::Unprocessable {
            detail: field.kind.empty_message(),
        });
    }
    if trimmed.len() > MAX_PLACE_LEN {
        return Err(ApiError::Unprocessable {
            detail: field.kind.too_long_message(),
        });
    }
    Ok(())
}

/// Which of the two place fields is being validated. An enum rather than a
/// `&'static str` because the error messages must be `'static` for the error type.
struct Place<'a> {
    kind: PlaceKind,
    value: &'a str,
}

#[derive(Clone, Copy)]
enum PlaceKind {
    Origin,
    Destination,
}

impl PlaceKind {
    fn empty_message(self) -> &'static str {
        match self {
            Self::Origin => "origin must not be empty",
            Self::Destination => "destination must not be empty",
        }
    }

    fn too_long_message(self) -> &'static str {
        match self {
            Self::Origin => "origin is too long",
            Self::Destination => "destination is too long",
        }
    }
}

fn validate_shipment_id(id: &str) -> Result<uuid::Uuid, ApiError> {
    uuid::Uuid::parse_str(id).map_err(|_| ApiError::BadRequest {
        detail: "the shipment id is not a UUID",
    })
}

fn shipment_from_proto(shipment: crate::proto::Shipment) -> Result<Shipment, ApiError> {
    // The canonical protobuf carries `status` as a string, so an unknown value is
    // a contract violation rather than an out-of-range enum.
    let status: ShipmentStatus =
        ShipmentStatus::from_proto(&shipment.status).ok_or(ApiError::BadGateway {
            detail: "the domain service returned an unknown or unset status",
        })?;

    Ok(Shipment {
        id: shipment.id,
        reference: shipment.reference,
        origin: shipment.origin,
        destination: shipment.destination,
        status,
        created_at: render_timestamp(&shipment.created_at),
        updated_at: render_timestamp(&shipment.updated_at),
    })
}

fn event_from_proto(event: crate::proto::ShipmentEvent) -> ShipmentEvent {
    // The payload is a JSON string by contract. If it does not parse, the raw
    // string is surfaced as a JSON string rather than dropped, so a timeline never
    // silently loses an entry over a formatting detail.
    let payload: Option<serde_json::Value> = if event.payload.is_empty() {
        None
    } else {
        let raw: String = event.payload;
        Some(serde_json::from_str(&raw).unwrap_or(serde_json::Value::String(raw)))
    };

    ShipmentEvent {
        id: event.id,
        shipment_id: event.shipment_id,
        event_type: event.r#type,
        payload,
        occurred_at: render_timestamp(&event.occurred_at),
        recorded_at: render_timestamp(&event.recorded_at),
    }
}

/// Attach the request id to a successful response too, so a client can quote it
/// whether the request succeeded or failed.
fn with_request_id<T: IntoResponse>(body: T, status: StatusCode, request_id: &str) -> Response {
    let mut response: Response = (status, body).into_response();
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

// ------------------------------------------------------------------- handlers

async fn create_shipment(
    State(state): State<Arc<AppState>>,
    Extension(request_id): Extension<RequestId>,
    Extension(trace): Extension<TraceContext>,
    headers: HeaderMap,
    Json(body): Json<CreateBody>,
) -> Result<Response, ApiError> {
    let request_id: String = request_id.0;
    let traceparent: String = traceparent_of(&trace);
    let idempotency_key: String = require_idempotency_key(&headers)?;

    validate_place(Place {
        kind: PlaceKind::Origin,
        value: &body.origin,
    })?;
    validate_place(Place {
        kind: PlaceKind::Destination,
        value: &body.destination,
    })?;

    let deadline: Deadline = RequestBudget::start(state.upstream_deadline).deadline();
    let request: CreateShipmentRequest = CreateShipmentRequest {
        idempotency_key,
        origin: body.origin.trim().to_string(),
        destination: body.destination.trim().to_string(),
        // Passed through rather than invented. The domain service requires 4 to
        // 64 characters of A-Z, a-z, 0-9 or '-', and this field used to be a
        // hardcoded empty string, which made every create fail at the domain
        // boundary as `bad_request`. Validation now happens once, in the domain
        // service that owns the rule, and its rejection maps to 422.
        reference: body.reference.trim().to_string(),
    };

    let mut client = state.client.lock().await;
    let answer = client
        .create_shipment(request, deadline, Some(&traceparent))
        .await?;

    let shipment: crate::proto::Shipment = answer.shipment.ok_or(ApiError::BadGateway {
        detail: "the domain service returned no shipment",
    })?;
    let rendered: Shipment = shipment_from_proto(shipment)?;

    // A replayed idempotency key returns 200; a fresh creation returns 201.
    let status: StatusCode = if answer.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };

    let location: String = format!("/v1/shipments/{}", rendered.id);
    let mut response: Response = with_request_id(Json(rendered), status, &request_id);
    if status == StatusCode::CREATED
        && let Ok(value) = HeaderValue::from_str(&location)
    {
        response
            .headers_mut()
            .insert(axum::http::header::LOCATION, value);
    }
    Ok(response)
}

async fn get_shipment(
    State(state): State<Arc<AppState>>,
    Extension(request_id): Extension<RequestId>,
    Extension(trace): Extension<TraceContext>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let request_id: String = request_id.0;
    let traceparent: String = traceparent_of(&trace);
    let uuid: uuid::Uuid = validate_shipment_id(&id)?;

    let deadline: Deadline = RequestBudget::start(state.upstream_deadline).deadline();
    let mut client = state.client.lock().await;
    let answer = client
        .get_shipment(
            GetShipmentRequest {
                id: uuid.to_string(),
            },
            deadline,
            Some(&traceparent),
        )
        .await?;

    let shipment: crate::proto::Shipment = answer.shipment.ok_or(ApiError::BadGateway {
        detail: "the domain service returned no shipment",
    })?;
    let rendered: Shipment = shipment_from_proto(shipment)?;

    Ok(with_request_id(Json(rendered), StatusCode::OK, &request_id))
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    page_size: Option<u32>,
    page_token: Option<String>,
}

async fn list_events(
    State(state): State<Arc<AppState>>,
    Extension(request_id): Extension<RequestId>,
    Extension(trace): Extension<TraceContext>,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> Result<Response, ApiError> {
    let request_id: String = request_id.0;
    let traceparent: String = traceparent_of(&trace);
    let uuid: uuid::Uuid = validate_shipment_id(&id)?;

    let page_size: u32 = query.page_size.unwrap_or(DEFAULT_PAGE_SIZE);
    if page_size == 0 || page_size > MAX_PAGE_SIZE {
        return Err(ApiError::BadRequest {
            detail: "page_size must be between 1 and 200",
        });
    }

    let deadline: Deadline = RequestBudget::start(state.upstream_deadline).deadline();
    let mut client = state.client.lock().await;
    let answer = client
        .list_events(
            ListEventsRequest {
                shipment_id: uuid.to_string(),
                // The canonical contract types this as int32. The external bound
                // (1..=200) is enforced above, so the cast cannot narrow.
                page_size: page_size as i32,
                page_token: query.page_token.unwrap_or_default(),
            },
            deadline,
            Some(&traceparent),
        )
        .await?;

    let next_page_token: Option<String> = if answer.next_page_token.is_empty() {
        None
    } else {
        Some(answer.next_page_token)
    };

    let page: EventPage = EventPage {
        events: answer.events.into_iter().map(event_from_proto).collect(),
        next_page_token,
    };

    Ok(with_request_id(Json(page), StatusCode::OK, &request_id))
}

async fn advance_status(
    State(state): State<Arc<AppState>>,
    Extension(request_id): Extension<RequestId>,
    Extension(trace): Extension<TraceContext>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AdvanceBody>,
) -> Result<Response, ApiError> {
    let request_id: String = request_id.0;
    let traceparent: String = traceparent_of(&trace);
    let uuid: uuid::Uuid = validate_shipment_id(&id)?;
    let idempotency_key: String = require_idempotency_key(&headers)?;

    let deadline: Deadline = RequestBudget::start(state.upstream_deadline).deadline();
    let mut client = state.client.lock().await;
    let answer = client
        .advance_status(
            AdvanceStatusRequest {
                id: uuid.to_string(),
                to_status: body.status.as_wire_str().to_string(),
                idempotency_key,
            },
            deadline,
            Some(&traceparent),
        )
        .await?;

    // The domain service decides. This branch renders its decision and nothing
    // more: it does not know, and must not learn, which transitions are legal.
    //
    // A rejection arrives as FAILED_PRECONDITION, which aegis-shipment's
    // `service::error` classifies as `UpstreamError::InvalidArgument`. The canonical
    // contract has no `rejected` field (it is not a message field in the pinned
    // revision), so the status code is the only rejection signal available. It is
    // mapped to 409 by `upstream.rs`, not re-decided here.
    let shipment: crate::proto::Shipment = answer.shipment.ok_or(ApiError::BadGateway {
        detail: "the domain service returned no shipment",
    })?;
    let rendered: Shipment = shipment_from_proto(shipment)?;

    Ok(with_request_id(Json(rendered), StatusCode::OK, &request_id))
}

// ------------------------------------------------------------------ operations

async fn healthz() -> Response {
    (StatusCode::OK, "ok").into_response()
}

/// Readiness is where a dependency check belongs. Liveness deliberately checks
/// nothing: a liveness probe that fails when `aegis-shipment` is down restarts
/// every pod during an upstream outage, turning a degradation into an incident.
async fn readyz(State(state): State<Arc<AppState>>) -> Response {
    let deadline: Deadline = RequestBudget::start(state.upstream_deadline).deadline();
    let mut client = state.client.lock().await;
    // A read of a well-formed but absent id is the cheapest call that proves the
    // channel works: `NotFound` is a successful round trip, not a failure.
    match client
        .get_shipment(
            GetShipmentRequest {
                id: uuid::Uuid::nil().to_string(),
            },
            deadline,
            None,
        )
        .await
    {
        Ok(_) | Err(crate::upstream::UpstreamError::NotFound) => {
            (StatusCode::OK, "ready").into_response()
        }
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "not ready").into_response(),
    }
}

/// Prometheus text exposition for this process.
///
/// Returns 200 with a well-formed body even before the first request, because a
/// fresh pod is scraped immediately and an error response records the target as
/// down.
async fn metrics() -> Response {
    match crate::metrics::Metrics::global().render() {
        Ok(body) => (
            StatusCode::OK,
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            )],
            body,
        )
            .into_response(),
        Err(error) => {
            // The registry cannot fail to encode in practice, but an HTTP 500
            // with no detail is still correct: the body must not leak internals.
            tracing::error!(error = %error, "metrics could not be rendered");
            ApiError::Internal {
                detail: "metrics could not be rendered",
            }
            .into_response_with("")
        }
    }
}

// ---------------------------------------------------------------------- router

/// Build the router.
///
/// The request-id layer is outermost so that every response, including one
/// produced by a rejection in a nested extractor, carries an `X-Request-Id`.
pub fn router(state: Arc<AppState>) -> Router {
    let protected: Router<Arc<AppState>> = Router::new()
        .route("/v1/shipments", post(create_shipment))
        .route("/v1/shipments/{id}", get(get_shipment))
        .route("/v1/shipments/{id}/events", get(list_events))
        .route("/v1/shipments/{id}/status", patch(advance_status))
        // Authentication is a property of the group, not of each handler.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_bearer_auth,
        ));

    Router::new()
        .merge(protected)
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        .fallback(not_found)
        // Metrics wraps everything, including `/metrics` itself and the
        // fallback, so a scrape of an unknown path is still counted. It sits
        // inside the request-id layer added by `main`, so ordering is:
        // request-id -> metrics -> route.
        .layer(axum::middleware::from_fn_with_state(
            crate::metrics::Metrics::global(),
            crate::metrics::record,
        ))
        .with_state(state)
}

async fn not_found() -> Response {
    ApiError::NotFound.into_response_with("")
}
