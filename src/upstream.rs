//! The gRPC client to `aegis-shipment`.
//!
//! Two properties are enforced here, in the type, not by convention:
//!
//! 1. **Every call carries a deadline.** [`ShipmentClient::call`] takes a
//!    [`Deadline`], and the only way to obtain one is a constructor. There is no
//!    method that reaches the network without one, so an unbounded wait is not
//!    expressible.
//! 2. **The deadline is propagated from the caller's own budget, never reset.**
//!    The edge takes its HTTP deadline and subtracts the time already spent, so
//!    a slow request cannot buy the domain service a fresh 1.5 s. The gRPC
//!    `grpc-timeout` header carries the remainder to the domain service, which
//!    then sees the same wall-clock budget the client sees.
//!
//! Trace context travels as a gRPC metadata key so the domain service's spans are
//! children of the edge's span rather than a new trace.

use std::time::{Duration, Instant};

use tonic::metadata::MetadataValue;
use tonic::transport::{Channel, Endpoint};

use crate::proto::shipment_service_client::ShipmentServiceClient;
use crate::proto::{
    AdvanceStatusRequest, AdvanceStatusResponse, CreateShipmentRequest, CreateShipmentResponse,
    GetShipmentRequest, GetShipmentResponse, ListEventsRequest, ListEventsResponse,
};

/// Metadata key carrying the W3C `traceparent` value downstream.
pub const TRACEPARENT_HEADER: &str = "traceparent";

/// Remaining time for one upstream call.
///
/// Constructed only from a budget, so it cannot be defaulted to "forever".
#[derive(Debug, Clone, Copy)]
pub struct Deadline {
    remaining: Duration,
}

impl Deadline {
    /// The full budget for this call, capped by the configured ceiling.
    pub fn from_budget_remaining(budget_remaining: Duration) -> Self {
        let remaining: Duration = budget_remaining.max(Duration::from_millis(1));
        Self { remaining }
    }

    pub fn remaining(&self) -> Duration {
        self.remaining
    }
}

/// A failure from the domain service, classified for the HTTP layer.
#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    #[error("deadline exceeded")]
    DeadlineExceeded,
    #[error("the domain service is unreachable")]
    Unavailable,
    #[error("the domain service reported not found")]
    NotFound,
    #[error("the domain service rejected the request")]
    InvalidArgument { detail: &'static str },
    #[error("the domain service reported a conflict")]
    AlreadyExists,
    #[error("unusable answer from the domain service")]
    Protocol { detail: &'static str },
    #[error("internal error")]
    Internal { detail: &'static str },
}
/// Wraps the generated tonic client so the deadline and trace metadata are
/// applied in one place.
pub struct ShipmentClient {
    inner: ShipmentServiceClient<Channel>,
}

impl ShipmentClient {
    /// Build a client whose channel connects on first use.
    ///
    /// Lazy on purpose. A service that refuses to start because a dependency is
    /// briefly down cannot serve its liveness probe and cannot recover on its own;
    /// it crash-loops instead. Starting with a disconnected channel means the edge
    /// comes up, reports itself unready, and starts serving when the domain
    /// service appears.
    pub fn lazy(endpoint: &str) -> Result<Self, UpstreamError> {
        let channel: Channel = Endpoint::from_shared(endpoint.to_string())
            .map_err(|_| UpstreamError::Internal {
                detail: "invalid gRPC endpoint",
            })?
            .connect_lazy();
        Ok(Self {
            inner: ShipmentServiceClient::new(channel),
        })
    }

    /// Bind to an already-built channel. Tests and the readiness probe use this.
    pub fn from_channel(channel: Channel) -> Self {
        Self {
            inner: ShipmentServiceClient::new(channel),
        }
    }

    fn request<T>(
        &self,
        message: T,
        deadline: Deadline,
        traceparent: Option<&str>,
    ) -> tonic::Request<T> {
        let mut request: tonic::Request<T> = tonic::Request::new(message);
        request.set_timeout(deadline.remaining());
        if let Some(parent) = traceparent
            && let Ok(value) = MetadataValue::try_from(parent)
        {
            // `from_static` is the infallible constructor: no `unwrap` belongs on
            // a request path, even for a literal that cannot fail.
            let key = tonic::metadata::MetadataKey::from_static(TRACEPARENT_HEADER);
            request.metadata_mut().insert(key, value);
        }
        request
    }

    pub async fn create_shipment(
        &mut self,
        message: CreateShipmentRequest,
        deadline: Deadline,
        traceparent: Option<&str>,
    ) -> Result<CreateShipmentResponse, UpstreamError> {
        let request = self.request(message, deadline, traceparent);
        self.inner
            .create_shipment(request)
            .await
            .map(|r| r.into_inner())
            .map_err(|s| classify_status(&s))
    }

    pub async fn get_shipment(
        &mut self,
        message: GetShipmentRequest,
        deadline: Deadline,
        traceparent: Option<&str>,
    ) -> Result<GetShipmentResponse, UpstreamError> {
        let request = self.request(message, deadline, traceparent);
        self.inner
            .get_shipment(request)
            .await
            .map(|r| r.into_inner())
            .map_err(|s| classify_status(&s))
    }

    pub async fn advance_status(
        &mut self,
        message: AdvanceStatusRequest,
        deadline: Deadline,
        traceparent: Option<&str>,
    ) -> Result<AdvanceStatusResponse, UpstreamError> {
        let request = self.request(message, deadline, traceparent);
        self.inner
            .advance_status(request)
            .await
            .map(|r| r.into_inner())
            .map_err(|s| classify_status(&s))
    }

    pub async fn list_events(
        &mut self,
        message: ListEventsRequest,
        deadline: Deadline,
        traceparent: Option<&str>,
    ) -> Result<ListEventsResponse, UpstreamError> {
        let request = self.request(message, deadline, traceparent);
        self.inner
            .list_events(request)
            .await
            .map(|r| r.into_inner())
            .map_err(|s| classify_status(&s))
    }
}

/// Map a gRPC status to the classified failure.
///
/// The gRPC status *message* is deliberately dropped for everything except the
/// two classes where the domain service owns a client-facing sentence. A raw
/// message from the domain service can contain a SQL fragment, a host name or a
/// stack frame, and it would be relayed to an external caller.
fn classify_status(status: &tonic::Status) -> UpstreamError {
    use tonic::Code;
    match status.code() {
        Code::DeadlineExceeded | Code::Cancelled => UpstreamError::DeadlineExceeded,
        Code::Unavailable => UpstreamError::Unavailable,
        Code::NotFound => UpstreamError::NotFound,
        Code::AlreadyExists | Code::Aborted => UpstreamError::AlreadyExists,
        Code::InvalidArgument => UpstreamError::InvalidArgument {
            detail: "the domain service rejected the request as invalid",
        },
        // An illegal state transition is a conflict between the request and the
        // resource's current state, so it maps to AlreadyExists (HTTP 409), not
        // to Protocol. Mapping it to Protocol produced 502 Bad Gateway, which
        // blamed the domain service for a client mistake and would page an
        // on-call engineer for a request that no server fault caused.
        Code::FailedPrecondition => UpstreamError::AlreadyExists,
        Code::ResourceExhausted => UpstreamError::Unavailable,
        Code::PermissionDenied | Code::Unauthenticated => UpstreamError::Internal {
            detail: "the edge is not authorised by the domain service",
        },
        Code::Unimplemented => UpstreamError::Protocol {
            detail: "the domain service does not implement this call",
        },
        _ => UpstreamError::Protocol {
            detail: "the domain service returned an error this edge cannot map",
        },
    }
}

/// The per-request time budget for one inbound request.
///
/// Created at the start of the handler from the configured ceiling, and queried
/// before each upstream call so the second call sees what is left after the
/// first.
#[derive(Debug, Clone, Copy)]
pub struct RequestBudget {
    started: Instant,
    ceiling: Duration,
}

impl RequestBudget {
    pub fn start(ceiling: Duration) -> Self {
        Self {
            started: Instant::now(),
            ceiling,
        }
    }

    /// Time left, never negative. A zero remainder becomes a 1 ms deadline, so
    /// the call fails fast with `DeadlineExceeded` rather than hanging.
    pub fn remaining(&self) -> Duration {
        self.ceiling.saturating_sub(self.started.elapsed())
    }

    pub fn deadline(&self) -> Deadline {
        Deadline::from_budget_remaining(self.remaining())
    }
}
