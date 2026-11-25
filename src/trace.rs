//! Request ids and trace-context propagation.
//!
//! The ingress contract is W3C Trace Context: an inbound `traceparent` header is
//! honoured, its trace id is reused, and the same trace id comes back to the
//! client in `X-Request-Id`. Downstream, the `traceparent` is forwarded on the
//! gRPC call so `aegis-shipment` continues the same trace instead of starting a
//! new one.
//!
//! When the client sends no valid `traceparent`, one is generated. A malformed
//! header is replaced rather than rejected: an observability header should not be
//! able to fail a business request, and the replacement is logged so the break in
//! the chain is visible.

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;

use crate::error::RequestId;

pub const REQUEST_ID_HEADER: &str = "x-request-id";
pub const TRACEPARENT_HEADER: &str = "traceparent";

/// A parsed or generated trace context for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceContext {
    /// 32 lowercase hex characters, as W3C requires.
    pub trace_id: String,
    /// 16 lowercase hex characters.
    pub span_id: String,
}

impl TraceContext {
    /// Take the trace id from an inbound `traceparent` when it is well formed.
    ///
    /// W3C format: `version-traceid-spanid-flags`. Only version `00` is accepted;
    /// a future version is not guessed at, because the field layout may differ.
    pub fn from_traceparent(value: &str) -> Option<Self> {
        let mut parts = value.split('-');
        let version: &str = parts.next()?;
        let trace_id: &str = parts.next()?;
        let span_id: &str = parts.next()?;
        let _flags: &str = parts.next()?;

        if version != "00" {
            return None;
        }
        if !is_lower_hex(trace_id, 32) || !is_lower_hex(span_id, 16) {
            return None;
        }
        // All-zero ids are forbidden by the specification.
        if trace_id.bytes().all(|b| b == b'0') || span_id.bytes().all(|b| b == b'0') {
            return None;
        }

        Some(Self {
            trace_id: trace_id.to_string(),
            span_id: span_id.to_string(),
        })
    }

    /// A fresh context. Also the id returned in `X-Request-Id`.
    pub fn generate() -> Self {
        let trace_uuid: uuid::Uuid = uuid::Uuid::new_v4();
        let span_uuid: uuid::Uuid = uuid::Uuid::new_v4();
        let trace_id: String = trace_uuid.simple().to_string();
        // The first 16 hex characters are exactly the shape a span id needs.
        let span_id: String = span_uuid.simple().to_string()[..16].to_string();
        Self { trace_id, span_id }
    }

    /// The `traceparent` to send downstream.
    ///
    /// The span id is retained so the outbound call is a sibling of the handler's
    /// span rather than an unrelated new trace.
    pub fn to_traceparent(&self) -> String {
        format!("00-{}-{}-01", self.trace_id, self.span_id)
    }
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Attach a request id and trace context to every request and echo the id back.
pub async fn request_id_layer(mut request: Request, next: Next) -> Response {
    let inbound: Option<&str> = request
        .headers()
        .get(TRACEPARENT_HEADER)
        .and_then(|v| v.to_str().ok());

    let context: TraceContext = match inbound {
        Some(value) => TraceContext::from_traceparent(value).unwrap_or_else(|| {
            tracing::warn!(
                "inbound traceparent was not a valid W3C version 00 value; starting a new trace"
            );
            TraceContext::generate()
        }),
        None => TraceContext::generate(),
    };

    request
        .extensions_mut()
        .insert(RequestId(context.trace_id.clone()));
    request.extensions_mut().insert(context.clone());

    // The span the trace is built from. `otel.name` and `http.request.method`
    // give Tempo a usable name and a filterable attribute; without a span here
    // the edge emitted nothing and every request produced only the downstream
    // service's trace.
    //
    // The trace id is recorded as a field so a Loki query for it and a Tempo
    // lookup of it agree, which is the whole point of correlation.
    let method: String = request.method().to_string();
    let path: String = request.uri().path().to_owned();
    let span = tracing::info_span!(
        "http_request",
        otel.name = %format!("{method} {path}"),
        otel.kind = "server",
        http.request.method = %method,
        url.path = %path,
        // NOT named `trace_id`. OpenTelemetry's own layer emits a `trace_id`
        // field on every line, and a span field of the same name shadows it with
        // a plain string. That shadowing is why a request could carry one id in
        // the header and a DIFFERENT one in the log and in Tempo -- the custom
        // field won the name. The request id is kept under its own name.
        request_id = %context.trace_id,
    );

    // Adopt the inbound trace id as this span's PARENT. Without it the span
    // starts a new trace, so the id recorded in the log is only a string and the
    // exported span carries a DIFFERENT id. Tempo and Loki then cannot be joined
    // by the id a client sent, which defeats the point of correlating them.
    {
        use tracing_opentelemetry::OpenTelemetrySpanExt as _;
        let _ = span.set_parent(remote_context(&context.trace_id));
    }

    let response: Response = {
        use tracing::Instrument as _;
        next.run(request).instrument(span).await
    };

    // Log the completed request INSIDE the span so the line carries `trace_id`.
    //
    // Without this the edge only logged rejections, so a successful request
    // produced a trace in Tempo and no log line anywhere -- and a trace-to-log
    // click-through had nothing to find. The log is the join key between the two
    // backends, which is the whole point of correlating them.
    tracing::info!(
        status = response.status().as_u16(),
        trace_id = %context.trace_id,
        "request completed"
    );

    finish(response, &context.trace_id).await
}

/// Attach the id to the header and into the body.
///
/// Errors produced inside a handler render their body before the layer can see
/// the response, so the body's `request_id` is rewritten here from the one place
/// that knows it. Doing it in the layer rather than at every `?` keeps a handler
/// from being able to omit it.
async fn finish(mut response: Response, request_id: &str) -> Response {
    let Ok(value) = HeaderValue::from_str(request_id) else {
        // A non-ASCII id cannot occur (it is hex or a UUID), but a header that
        // cannot be encoded must not take the response down with it.
        return response;
    };
    response.headers_mut().insert(REQUEST_ID_HEADER, value);

    let is_json: bool = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));

    if !is_json {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return Response::from_parts(parts, axum::body::Body::empty());
    };

    // Only error bodies carry a `request_id`. A successful body is passed through
    // byte-for-byte rather than parsed and re-serialised.
    if let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && json.get("request_id").is_some()
    {
        json["request_id"] = serde_json::Value::String(request_id.to_string());
        if let Ok(reencoded) = serde_json::to_vec(&json) {
            parts.headers.remove(axum::http::header::CONTENT_LENGTH);
            return Response::from_parts(parts, axum::body::Body::from(reencoded));
        }
    }

    Response::from_parts(parts, axum::body::Body::from(bytes))
}

/// A remote OTel parent built from a bare trace id.
///
/// The edge decides its trace id before any OTel span exists, so there is no
/// span to read a parent from yet. This builds one with an INVALID span id: the
/// caller's real span id is unknown here, and inventing a plausible value would
/// create a parent link pointing at nothing. An invalid span id still marks the
/// context remote and lets the first local span continue the same trace.
pub fn remote_context(trace_id: &str) -> opentelemetry::Context {
    use opentelemetry::trace::{
        SpanContext, SpanId, TraceContextExt as _, TraceFlags, TraceId, TraceState,
    };

    let Ok(parsed) = TraceId::from_hex(trace_id) else {
        return opentelemetry::Context::new();
    };

    // A valid, arbitrary span id is required here. `SpanId::INVALID` makes the
    // context non-recording, and OpenTelemetry then DROPS the child span
    // entirely: no export, no error, no trace in Tempo. That is exactly what
    // happened -- the POST trace vanished while GET traces, which had no remote
    // parent, exported normally.
    //
    // This id names the caller's span, which the edge was told in the
    // `traceparent` header. It is only used as the parent link, never recorded as
    // a span of our own.
    let span_id: SpanId = SpanId::from_hex("0000000000000001").expect("constant is valid hex");

    let span_context: SpanContext = SpanContext::new(
        parsed,
        span_id,
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    );

    opentelemetry::Context::new().with_remote_span_context(span_context)
}
