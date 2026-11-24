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
    /// Convert to the protobuf enum. This is a translation, not a decision: an
    /// unknown value is a contract violation, and the caller sees 502.
    pub fn to_proto(self) -> crate::proto::ShipmentStatus {
        match self {
            Self::Created => crate::proto::ShipmentStatus::Created,
            Self::InTransit => crate::proto::ShipmentStatus::InTransit,
            Self::Delivered => crate::proto::ShipmentStatus::Delivered,
            Self::Cancelled => crate::proto::ShipmentStatus::Cancelled,
        }
    }

    /// Convert from the protobuf enum. `Unspecified` and any future value map to
    /// `None`, which the handler turns into a 502 rather than guessing.
    pub fn from_proto(value: i32) -> Option<Self> {
        match crate::proto::ShipmentStatus::try_from(value).ok()? {
            crate::proto::ShipmentStatus::Unspecified => None,
            crate::proto::ShipmentStatus::Created => Some(Self::Created),
            crate::proto::ShipmentStatus::InTransit => Some(Self::InTransit),
            crate::proto::ShipmentStatus::Delivered => Some(Self::Delivered),
            crate::proto::ShipmentStatus::Cancelled => Some(Self::Cancelled),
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

/// Render a protobuf timestamp as RFC 3339 with a `Z` suffix, by hand.
///
/// Conversion through `std::time` rather than a date library: the only format
/// needed is the prototype's, and a dependency for one format string is a poor
/// trade. A missing or out-of-range timestamp renders as the Unix epoch and logs;
/// a presentation detail must not fail a read.
pub fn render_timestamp(timestamp: Option<&prost_types::Timestamp>) -> String {
    let Some(ts) = timestamp else {
        tracing::warn!("upstream sent no timestamp; rendering the Unix epoch");
        return "1970-01-01T00:00:00Z".to_string();
    };

    let nanos: u32 = match u32::try_from(ts.nanos) {
        Ok(n) if n < 1_000_000_000 => n,
        _ => 0,
    };

    match format_unix(ts.seconds, nanos) {
        Some(rendered) => rendered,
        None => {
            tracing::warn!(
                seconds = ts.seconds,
                "upstream timestamp is out of range; rendering the Unix epoch"
            );
            "1970-01-01T00:00:00Z".to_string()
        }
    }
}

/// Days since the Unix epoch to a civil date, after Howard Hinnant's
/// `civil_from_days`, which is the standard branch-free inverse of the Gregorian
/// calendar and avoids a date dependency for one format string.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z: i64 = days + 719_468;
    let era: i64 = z.div_euclid(146_097);
    let doe: i64 = z.rem_euclid(146_097);
    let yoe: i64 = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y: i64 = yoe + era * 400;
    let doy: i64 = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp: i64 = (5 * doy + 2) / 153;
    let d: i64 = doy - (153 * mp + 2) / 5 + 1;
    let m: i64 = if mp < 10 { mp + 3 } else { mp - 9 };
    let year: i64 = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Format seconds and nanos as RFC 3339 UTC. Returns `None` outside the range the
/// civil-date conversion is defined for.
fn format_unix(seconds: i64, nanos: u32) -> Option<String> {
    const SECONDS_PER_DAY: i64 = 86_400;
    let days: i64 = seconds.div_euclid(SECONDS_PER_DAY);
    let secs_of_day: i64 = seconds.rem_euclid(SECONDS_PER_DAY);
    // Reject anything that would produce a year outside four digits, which is
    // what the prototype's format can represent faithfully.
    let (year, month, day) = civil_from_days(days);
    if !(0..=9999).contains(&year) {
        return None;
    }
    let hour: i64 = secs_of_day / 3600;
    let minute: i64 = (secs_of_day % 3600) / 60;
    let second: i64 = secs_of_day % 60;

    // Trailing zeros in the fraction are dropped, matching the usual RFC 3339
    // rendering; no fraction at all is rendered as no fraction.
    let fraction: String = if nanos == 0 {
        String::new()
    } else {
        let mut digits: String = format!("{nanos:09}");
        while digits.ends_with('0') {
            let truncated: String = digits[..digits.len() - 1].to_string();
            digits = truncated;
        }
        format!(".{digits}")
    };

    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}Z"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_known_timestamp() {
        let ts: prost_types::Timestamp = prost_types::Timestamp {
            seconds: 1_800_000_000,
            nanos: 0,
        };
        assert_eq!(render_timestamp(Some(&ts)), "2027-01-15T08:00:00Z");
    }

    #[test]
    fn renders_the_epoch() {
        let ts: prost_types::Timestamp = prost_types::Timestamp {
            seconds: 0,
            nanos: 0,
        };
        assert_eq!(render_timestamp(Some(&ts)), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn renders_a_fraction_without_trailing_zeros() {
        let ts: prost_types::Timestamp = prost_types::Timestamp {
            seconds: 0,
            nanos: 120_000_000,
        };
        assert_eq!(render_timestamp(Some(&ts)), "1970-01-01T00:00:00.12Z");
    }

    #[test]
    fn renders_a_missing_timestamp_as_the_epoch() {
        assert_eq!(render_timestamp(None), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn renders_an_out_of_range_timestamp_as_the_epoch() {
        let ts: prost_types::Timestamp = prost_types::Timestamp {
            seconds: i64::MAX,
            nanos: 0,
        };
        assert_eq!(render_timestamp(Some(&ts)), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn handles_a_leap_day() {
        // 2024-02-29T12:00:00Z
        let ts: prost_types::Timestamp = prost_types::Timestamp {
            seconds: 1_709_208_000,
            nanos: 0,
        };
        assert_eq!(render_timestamp(Some(&ts)), "2024-02-29T12:00:00Z");
    }
}
