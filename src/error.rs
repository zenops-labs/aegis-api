//! The one place an error becomes an HTTP response.
//!
//! Two rules hold for every variant below:
//!
//! 1. **The status code is chosen here and nowhere else.** A handler returns an
//!    [`ApiError`]; this module is the only code that picks a status.
//! 2. **The body never carries anything the caller did not already know.** No
//!    upstream message, no gRPC status text, no panic message, no backtrace. The
//!    body is a stable `code`, the `request_id`, and a fixed-vocabulary summary.
//!
//! The `code` is what a client branches on. Its string values are in the OpenAPI
//! enum and are a compatibility surface: they can be added to, never repurposed.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::jwt::JwtError;
use crate::upstream::UpstreamError;

/// Correlation id for one request, stored in the request extensions by
/// [`crate::trace::request_id_layer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

/// The response body for every error this service returns.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub request_id: String,
    /// A fixed-vocabulary summary, except where a domain-owned reason is
    /// deliberately relayed. Never an upstream error string.
    pub message: String,
}

/// Every failure mode, with the status code it deliberately maps to.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    // ---- 401 ---------------------------------------------------------------
    #[error("the request is not authenticated")]
    Unauthenticated { reason: JwtError },

    // ---- 400 ---------------------------------------------------------------
    #[error("the request is malformed")]
    BadRequest { detail: &'static str },

    // ---- 404 ---------------------------------------------------------------
    #[error("no such shipment")]
    NotFound,

    // ---- 409 ---------------------------------------------------------------
    /// The domain service answered "this transition is not allowed". The reason
    /// is the domain service's own vocabulary, rendered as-is; the edge does not
    /// interpret it and does not decide the rule.
    #[error("the domain service rejected the status transition")]
    Conflict { reason: String },

    // ---- 422 ---------------------------------------------------------------
    #[error("the request is well formed but cannot be processed")]
    Unprocessable { detail: &'static str },

    // ---- 501 ---------------------------------------------------------------
    #[error("the endpoint is reserved but not implemented")]
    NotImplemented,

    // ---- 502 ---------------------------------------------------------------
    /// The domain service answered with something unusable: a protocol error, an
    /// unexpected response shape, or an error class with no better mapping.
    #[error("the domain service gave an unusable answer")]
    BadGateway { detail: &'static str },

    // ---- 503 ---------------------------------------------------------------
    #[error("the domain service is unreachable")]
    ServiceUnavailable,

    // ---- 504 ---------------------------------------------------------------
    #[error("the deadline expired before the domain service answered")]
    GatewayTimeout,

    // ---- 500 ---------------------------------------------------------------
    /// A bug. The detail is for the log only; the response says nothing.
    #[error("internal error")]
    Internal { detail: &'static str },
}

impl ApiError {
    /// Status code and stable code string, in one place so they cannot drift.
    pub fn classify(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Unauthenticated { .. } => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::BadRequest { .. } => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict { .. } => (StatusCode::CONFLICT, "conflict"),
            Self::Unprocessable { .. } => {
                (StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity")
            }
            Self::NotImplemented => (StatusCode::NOT_IMPLEMENTED, "not_implemented"),
            Self::BadGateway { .. } => (StatusCode::BAD_GATEWAY, "bad_gateway"),
            Self::ServiceUnavailable => (StatusCode::SERVICE_UNAVAILABLE, "service_unavailable"),
            Self::GatewayTimeout => (StatusCode::GATEWAY_TIMEOUT, "gateway_timeout"),
            Self::Internal { .. } => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        }
    }

    /// The summary placed in the body. A fixed string per case, except where a
    /// domain-owned reason is deliberately relayed.
    ///
    /// Nothing here is built from an upstream status code, an internal type name,
    /// or a panic payload: those go to the log through [`Self::log_detail`].
    pub fn message(&self) -> String {
        match self {
            Self::Unauthenticated { .. } => "the bearer token was not accepted".to_string(),
            Self::BadRequest { detail } => (*detail).to_string(),
            Self::NotFound => "no shipment with that identifier exists".to_string(),
            Self::Conflict { reason } => reason.clone(),
            Self::Unprocessable { detail } => (*detail).to_string(),
            Self::NotImplemented => "this endpoint is reserved and not implemented".to_string(),
            Self::BadGateway { detail } => (*detail).to_string(),
            Self::ServiceUnavailable => "the domain service is unreachable".to_string(),
            Self::GatewayTimeout => {
                "the domain service did not answer before the deadline".to_string()
            }
            Self::Internal { .. } => "an internal error occurred".to_string(),
        }
    }

    /// Detail for the log only. Never call this from the response path.
    pub fn log_detail(&self) -> String {
        match self {
            Self::Unauthenticated { reason } => format!("jwt rejected: {reason}"),
            Self::BadRequest { detail } => (*detail).to_string(),
            Self::NotFound => "not found".to_string(),
            Self::Conflict { reason } => format!("domain rejected the transition: {reason}"),
            Self::Unprocessable { detail } => (*detail).to_string(),
            Self::NotImplemented => "not implemented".to_string(),
            Self::BadGateway { detail } => (*detail).to_string(),
            Self::ServiceUnavailable => "upstream unavailable".to_string(),
            Self::GatewayTimeout => "upstream deadline exceeded".to_string(),
            Self::Internal { detail } => (*detail).to_string(),
        }
    }

    /// Render the response, with the request id supplied by the caller.
    ///
    /// The id is a parameter rather than read from a thread-local: `IntoResponse`
    /// has no access to the request, and inventing a global would break the
    /// per-request guarantee. Handlers and the fallback both go through here.
    pub fn into_response_with(self, request_id: &str) -> Response {
        let (status, code): (StatusCode, &'static str) = self.classify();

        if status.is_server_error() {
            // The operator needs the cause; the client must not have it.
            tracing::error!(error = %self.log_detail(), "request failed");
        } else {
            tracing::info!(error = %self.log_detail(), "request rejected");
        }

        let body: ErrorBody = ErrorBody {
            code,
            request_id: request_id.to_string(),
            message: self.message(),
        };

        let mut response: Response = (status, Json(body)).into_response();

        if status == StatusCode::UNAUTHORIZED {
            // RFC 9110: a 401 must name the scheme the client should use. It
            // must not say why the token failed, which would be an oracle.
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }

        response
    }
}

/// An error together with the request id it belongs to.
///
/// Extractors cannot see the response, so they cannot stash the id; carrying it
/// in the rejection keeps the id out of a global and out of the handler body.
#[derive(Debug)]
pub struct Rejection {
    pub error: ApiError,
    pub request_id: String,
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        self.error.into_response_with(&self.request_id)
    }
}

/// A handler-level error rendered without a request id.
///
/// This path exists only so that Axum can turn a handler's `Err` into a response;
/// in the running service [`crate::trace::request_id_layer`] rewrites the body's
/// `request_id` once the id is known. A test that asserts a non-empty
/// `request_id` therefore proves the layer ran, not merely that the code path
/// exists.
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.into_response_with("")
    }
}

/// Map a gRPC client failure to the HTTP answer it deserves.
///
/// The distinction that matters operationally is between "the domain said no"
/// (a rule outcome, 409), "the domain is not there" (an availability failure,
/// 503) and "the domain answered but the answer was unusable" (502). Collapsing
/// those three into one 500 destroys the signal that tells an operator whether to
/// page someone or to read the domain service's transition table.
impl From<UpstreamError> for ApiError {
    fn from(error: UpstreamError) -> Self {
        match error {
            UpstreamError::DeadlineExceeded => Self::GatewayTimeout,
            UpstreamError::Unavailable => Self::ServiceUnavailable,
            UpstreamError::NotFound => Self::NotFound,
            UpstreamError::InvalidArgument { detail } => Self::BadRequest { detail },
            UpstreamError::AlreadyExists => Self::Conflict {
                reason: "the domain service reported a conflict".to_string(),
            },
            UpstreamError::Protocol { detail } => Self::BadGateway { detail },
            UpstreamError::Internal { detail } => Self::Internal { detail },
        }
    }
}
