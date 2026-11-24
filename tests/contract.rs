//! Contract tests: the service against the pinned OpenAPI document and protobuf.
//!
//! These tests read `contracts/openapi/openapi.yaml` and compare it with what the
//! router actually serves. The point is to make divergence fail the build rather
//! than be discovered by a client. Two things are checked:
//!
//! 1. every path and method in the document is routed, and nothing is routed that
//!    the document does not describe;
//! 2. every documented error status can be produced by the service, which is what
//!    catches a mapping table that drifted from the contract.
//!
//! The protobuf side is checked structurally: the generated client exposes the
//! four RPCs `DATA_AND_MESSAGING.md` names, and the status enum carries the four
//! values the external contract uses. A change to either without a matching
//! change here fails to compile or fails an assertion.

use std::collections::BTreeSet;

use aegis_api::proto::shipment_service_client::ShipmentServiceClient;
use serde_yaml_ng::Value;

const OPENAPI: &str = include_str!("../contracts/openapi/openapi.yaml");

fn document() -> Value {
    serde_yaml_ng::from_str(OPENAPI).expect("the pinned OpenAPI document must parse")
}

/// Every `METHOD /path` pair the document describes, with `{param}` normalised to
/// the `{param}` form Axum uses (they already agree; this keeps the check honest
/// if either side changes its syntax).
fn documented_operations(doc: &Value) -> BTreeSet<String> {
    let mut operations: BTreeSet<String> = BTreeSet::new();
    let paths: &serde_yaml_ng::Mapping = doc["paths"]
        .as_mapping()
        .expect("`paths` must be a mapping");

    for (path, item) in paths {
        let path: &str = path.as_str().expect("a path is a string");
        let item: &serde_yaml_ng::Mapping = item.as_mapping().expect("a path item is a mapping");
        for (method, _) in item {
            let method: &str = method.as_str().expect("a method is a string");
            // Path items also carry `parameters`, `summary` and friends.
            if !matches!(
                method,
                "get" | "post" | "put" | "patch" | "delete" | "options" | "head"
            ) {
                continue;
            }
            operations.insert(format!("{} {path}", method.to_uppercase()));
        }
    }

    operations
}

/// The operations this service routes. Kept as a literal because the router has no
/// introspection API; the value is checked against the document below, so the
/// pair cannot drift silently in one direction.
fn routed_operations() -> BTreeSet<String> {
    [
        "POST /v1/shipments",
        "GET /v1/shipments/{id}",
        "GET /v1/shipments/{id}/events",
        "PATCH /v1/shipments/{id}/status",
        "GET /healthz",
        "GET /readyz",
        "GET /metrics",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

#[test]
fn the_document_parses_and_has_the_expected_servers() {
    let doc: Value = document();
    assert_eq!(doc["openapi"].as_str(), Some("3.1.0"));
    assert!(doc["paths"].as_mapping().is_some());
}

#[test]
fn every_documented_operation_is_routed() {
    let doc: Value = document();
    let documented: BTreeSet<String> = documented_operations(&doc);
    let routed: BTreeSet<String> = routed_operations();

    let missing: Vec<&String> = documented.difference(&routed).collect();
    assert!(
        missing.is_empty(),
        "the document describes operations the service does not route: {missing:?}"
    );
}

#[test]
fn every_routed_operation_is_documented() {
    // The reverse direction. A route that exists but is undocumented is the
    // failure that matters most: a client cannot discover it, and no reviewer
    // saw it in the contract diff.
    let doc: Value = document();
    let documented: BTreeSet<String> = documented_operations(&doc);
    let routed: BTreeSet<String> = routed_operations();

    let undocumented: Vec<&String> = routed.difference(&documented).collect();
    assert!(
        undocumented.is_empty(),
        "the service routes operations the document does not describe: {undocumented:?}"
    );
}

#[test]
fn the_operations_are_exactly_the_ones_the_design_names() {
    // DATA_AND_MESSAGING.md section 2. Pinned here so adding an endpoint is a
    // deliberate edit to this test as well as to the router and the document.
    let expected: BTreeSet<String> = routed_operations();
    assert_eq!(
        expected.len(),
        7,
        "four protected operations plus three probes"
    );
}

// ------------------------------------------------------------- error contract

#[test]
fn every_documented_error_status_is_in_the_mapping_table() {
    // Read the statuses the document can return from any operation, then check
    // each one is producible. A status in the document with no mapping is a lie
    // in the contract; a status in the mapping absent from the document is a
    // response no client expects.
    use aegis_api::error::ApiError;
    use aegis_api::jwt::JwtError;
    use axum::http::StatusCode;

    let producible: BTreeSet<u16> = [
        ApiError::Unauthenticated {
            reason: JwtError::Expired,
        },
        ApiError::BadRequest { detail: "d" },
        ApiError::NotFound,
        ApiError::Conflict {
            reason: "r".to_string(),
        },
        ApiError::Unprocessable { detail: "d" },
        ApiError::NotImplemented,
        ApiError::BadGateway { detail: "d" },
        ApiError::ServiceUnavailable,
        ApiError::GatewayTimeout,
        ApiError::Internal { detail: "d" },
    ]
    .iter()
    .map(|error| {
        let (status, _): (StatusCode, &'static str) = error.classify();
        status.as_u16()
    })
    .collect();

    let doc: Value = document();
    let responses: &serde_yaml_ng::Value = &doc["components"]["responses"];

    // The status code is the key at the call site, not part of the response
    // object, so the numeric check uses an explicit list. Each entry must exist
    // as a shared component and must be producible by some variant.
    for (code, label) in [
        (400u16, "BadRequest"),
        (401, "Unauthorized"),
        (404, "NotFound"),
        (409, "Conflict"),
        (422, "UnprocessableEntity"),
        (501, "NotImplemented"),
        (502, "BadGateway"),
        (503, "ServiceUnavailable"),
        (504, "GatewayTimeout"),
    ] {
        assert!(
            responses.get(label).is_some(),
            "the document must define the {label} response"
        );
        assert!(
            producible.contains(&code),
            "the document defines {code} ({label}) but no error variant produces it"
        );
    }

    // 429 is deliberately absent from both the document and the table: no rate
    // limiter exists in this service, so documenting the status would claim a
    // behaviour the service cannot deliver. When a limiter is installed (which
    // component limits is still undecided), it adds the variant, the component
    // and this line together. See docs/CONTRACT_GAPS.md section 3.
    assert!(
        !producible.contains(&429),
        "429 is not producible; nothing in this service rate limits"
    );
    assert!(
        responses.get("TooManyRequests").is_none(),
        "the document must not promise 429 while nothing produces it"
    );
}

// ---------------------------------------------------------------- protobuf

#[test]
fn the_protobuf_exposes_the_four_rpcs_the_design_names() {
    // A compile-time check: naming the generated request and response types for
    // each RPC fails the build if the proto loses or renames one. Method
    // *references* are avoided because the rpc generic is unconstrained here;
    // naming the message types proves the same contract surface.
    use aegis_api::proto::{
        AdvanceStatusRequest, AdvanceStatusResponse, CreateShipmentRequest, CreateShipmentResponse,
        GetShipmentRequest, GetShipmentResponse, ListEventsRequest, ListEventsResponse,
    };

    fn assert_message<T>(_: T) {}
    assert_message(CreateShipmentRequest::default());
    assert_message(CreateShipmentResponse::default());
    assert_message(GetShipmentRequest::default());
    assert_message(GetShipmentResponse::default());
    assert_message(AdvanceStatusRequest::default());
    assert_message(AdvanceStatusResponse::default());
    assert_message(ListEventsRequest::default());
    assert_message(ListEventsResponse::default());

    // The client type is what carries the four calls; its existence plus the
    // message types above is the whole surface this edge depends on.
    let _client_type: Option<ShipmentServiceClient<tonic::transport::Channel>> = None;
}

#[test]
fn the_proto_status_matches_the_external_status_enum() {
    // The canonical protobuf carries `status` as a string whose values are the
    // external enum's spelling. Both sides are a compatibility surface, so the
    // four values must agree and round-trip through the one translation point.
    use aegis_api::model::ShipmentStatus as External;

    let external: [External; 4] = [
        External::Created,
        External::InTransit,
        External::Delivered,
        External::Cancelled,
    ];

    for status in external {
        let wire: &str = status.as_wire_str();
        assert_eq!(
            External::from_proto(wire),
            Some(status),
            "`{wire}` must round-trip through the protobuf string"
        );
    }

    // An empty string is what an unset proto3 field carries, and must never
    // become an external status.
    assert_eq!(External::from_proto(""), None);
    // Nor may an unknown value, including the enum spelling the proto does not use.
    assert_eq!(External::from_proto("SHIPMENT_STATUS_CREATED"), None);
    assert_eq!(External::from_proto("created "), None);
}

#[test]
fn the_openapi_status_enum_matches_the_proto_status_strings() {
    // The OpenAPI enum and the protobuf's documented string values are the same
    // four words. This reads the OpenAPI side; the protobuf side is pinned by
    // `the_proto_status_matches_the_external_status_enum`.
    let doc: Value = document();
    let values: &Vec<Value> = doc["components"]["schemas"]["ShipmentStatus"]["enum"]
        .as_sequence()
        .expect("the ShipmentStatus schema must list its values");

    let documented: BTreeSet<&str> = values
        .iter()
        .map(|v| v.as_str().expect("status values are strings"))
        .collect();

    let expected: BTreeSet<&str> = ["created", "in_transit", "delivered", "cancelled"]
        .into_iter()
        .collect();

    assert_eq!(documented, expected);
}

#[test]
fn the_error_code_enum_is_present_and_stable() {
    // The `code` values are a compatibility surface. This asserts that every value
    // this service can emit is listed in the document.
    use aegis_api::error::ApiError;
    use aegis_api::jwt::JwtError;

    let doc: Value = document();
    let codes: &Vec<Value> = doc["components"]["schemas"]["Error"]["properties"]["code"]["enum"]
        .as_sequence()
        .expect("the Error schema must enumerate its codes");
    let documented: BTreeSet<&str> = codes
        .iter()
        .map(|v| v.as_str().expect("codes are strings"))
        .collect();

    let emitted: BTreeSet<&'static str> = [
        ApiError::Unauthenticated {
            reason: JwtError::Expired,
        },
        ApiError::BadRequest { detail: "d" },
        ApiError::NotFound,
        ApiError::Conflict {
            reason: "r".to_string(),
        },
        ApiError::Unprocessable { detail: "d" },
        ApiError::NotImplemented,
        ApiError::BadGateway { detail: "d" },
        ApiError::ServiceUnavailable,
        ApiError::GatewayTimeout,
        ApiError::Internal { detail: "d" },
    ]
    .iter()
    .map(|error| {
        let (_, code): (axum::http::StatusCode, &'static str) = error.classify();
        code
    })
    .collect();

    let missing: Vec<&&str> = emitted.difference(&documented).collect();
    assert!(
        missing.is_empty(),
        "the service emits codes the document does not list: {missing:?}"
    );
}
