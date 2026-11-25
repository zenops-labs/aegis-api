//! The wire shapes for the REST surface, mirroring `contracts/openapi/openapi.yaml`.
//!
//! These types are the edge's view only. They are deliberately separate from the
//! generated protobuf types so that a change to the upstream contract does not
//! silently change the external API: a field has to be carried across the boundary
//! on purpose.
//!
//! The status type is an enum with the four members in the contract and no logic.
//! It has no `is_valid_transition` method and must never gain one: the transition
//! table belongs to `aegis-shipment`.

use serde::{Deserialize, Serialize};

/// Shipment status, as the external contract names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentStatus {
    Created,
    InTransit,
    Delivered,
    Cancelled,
}

impl ShipmentStatus {
    /// The wire name, which is also the external contract's spelling.
    ///
    /// The canonical protobuf carries `status` as a string rather than an enum
    /// (see the PROVISIONAL note on the field in
    /// `contracts/proto/aegis/shipment/v1/shipment.proto`), so rendering and
    /// parsing meet in one place here. Turning an unknown string into 502 is a
    /// contract violation, not a decision the edge may make silently.
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::InTransit => "in_transit",
            Self::Delivered => "delivered",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parse from the protobuf string. Anything unrecognised maps to `None`,
    /// which the handler turns into a 502 rather than guessing.
    pub fn from_proto(value: &str) -> Option<Self> {
        match value {
            "created" => Some(Self::Created),
            "in_transit" => Some(Self::InTransit),
            "delivered" => Some(Self::Delivered),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Shipment {
    pub id: String,
    pub reference: String,
    pub origin: String,
    pub destination: String,
    pub status: ShipmentStatus,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateShipmentRequest {
    // The canonical protobuf requires a reference of 4 to 64 characters, and the
    // domain service rejects an empty one with INVALID_ARGUMENT. This field was
    // absent, so the edge sent `reference: ""` and every create failed as
    // `bad_request` at the domain boundary while the edge looked healthy.
    //
    // Making it required here is the honest fix: it is a required field of the
    // contract the edge claims to implement, and an optional field that the
    // server always rejects is worse than a required one that says so.
    pub reference: String,
    pub origin: String,
    pub destination: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvanceStatusRequest {
    pub status: ShipmentStatus,
}

#[derive(Debug, Serialize)]
pub struct ShipmentEvent {
    pub id: String,
    pub shipment_id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    /// Carried through from the domain service without interpretation; `None`
    /// when the domain service sent an empty payload.
    pub payload: Option<serde_json::Value>,
    pub occurred_at: String,
    pub recorded_at: String,
}

#[derive(Debug, Serialize)]
pub struct EventPage {
    pub events: Vec<ShipmentEvent>,
    pub next_page_token: Option<String>,
}

/// Pass through a timestamp the domain service rendered as RFC 3339.
///
/// The canonical protobuf carries timestamps as RFC 3339 strings rather than
/// `google.protobuf.Timestamp` (a PROVISIONAL field choice recorded in the
/// contract). The edge does not re-format them: re-serialising a timestamp is
/// how a timezone suffix or a fractional second gets silently dropped. An empty
/// value means the domain service broke its contract, and the epoch is a
/// visible placeholder rather than a panic on a read path.
pub fn render_timestamp(wire: &str) -> String {
    if wire.is_empty() {
        tracing::warn!("upstream sent an empty timestamp; rendering the Unix epoch");
        return "1970-01-01T00:00:00Z".to_string();
    }
    wire.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_a_timestamp_through_unchanged() {
        assert_eq!(
            render_timestamp("2027-01-15T08:00:00Z"),
            "2027-01-15T08:00:00Z"
        );
    }

    #[test]
    fn preserves_a_fractional_second() {
        assert_eq!(
            render_timestamp("2027-01-15T08:00:00.120000000Z"),
            "2027-01-15T08:00:00.120000000Z"
        );
    }

    #[test]
    fn renders_an_empty_timestamp_as_the_epoch() {
        assert_eq!(render_timestamp(""), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn leaves_a_leap_day_alone() {
        assert_eq!(
            render_timestamp("2024-02-29T12:00:00Z"),
            "2024-02-29T12:00:00Z"
        );
    }
}
