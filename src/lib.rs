//! The Aegis external REST edge.
//!
//! Scope is fixed by ADR-0004: REST, JWT validation, a gRPC client, no domain
//! rules, no database. Nothing in this crate decides what a shipment may do; it
//! forwards and renders. A function here that inspects a status value to decide
//! whether a transition is legal is a bug, not a feature.

pub mod clock;
pub mod config;
pub mod error;
pub mod jwt;
pub mod metrics;
pub mod model;
pub mod routes;
pub mod telemetry;
pub mod trace;
pub mod upstream;

/// The upstream gRPC contract, generated from `contracts/proto/shipment.proto`.
pub mod proto {
    tonic::include_proto!("aegis.shipment.v1");
}
