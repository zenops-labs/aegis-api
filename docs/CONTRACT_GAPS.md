# Contract gaps found while implementing AEGIS-054

**Status:** `Proposed`, superseded in part. Section 1 is resolved by AEGIS-062 and
is kept because it records what the pin replaced; sections 2 and 4 now record
gaps found against the canonical contract, and section 5 is new. **Next action:**
section 5's two items need a contract change in `aegis-project` before the edge
and the domain service agree.

`syntax: "proto3"`, `aegis.shipment.v1`.

## 1. RESOLVED (AEGIS-062): `aegis-project/contracts/` now exists

This section originally recorded that `aegis-project/contracts/` did not exist,
and that this repository therefore carried a private copy. That copy turned out to
disagree with `aegis-shipment`'s reconstruction on the **wire shapes**, not just on
comments: `status` was an enum here and a string there, timestamps were
`google.protobuf.Timestamp` here and RFC 3339 strings there, `CreateShipmentRequest`
numbered `idempotency_key` as field 1 whereas the canonical contract adds a
`reference` field, `AdvanceStatusRequest` sent an enum while canonical sends a
string, and canonical has no `TransitionRejection` message at all. That is the
drift ADR-0003 exists to prevent, and it was invisible to either repository's own
tests.

`aegis-project/contracts/` is canonical as of 2026-11-25. This repository now
vendors the canonical files and pins them:

- `contracts/PINNED_CONTRACT` names the `aegis-project` commit and the files.
- `scripts/verify-contract-pin.sh` recomputes the SHA-256 of each vendored file
  against the same file at that commit, and fails on any byte of difference.

The vendored files are no longer authoritative and must not be edited. See
`docs/CONTRACT_PINNING.md` for the route and its limitation.

## 2. Endpoints the design table implies but does not fully define

| Endpoint | Gap | Provisional answer in this build |
| --- | --- | --- |
| `POST /v1/shipments` | The table says "idempotent on `Idempotency-Key`" but not whether the header is mandatory, nor what a replay returns | Header required (422 if absent); replay returns `200` with the original shipment rather than `201` |
| `GET /v1/shipments/{id}/events` | "paginated" with no page-size bound or token format | `page_size` default 50, range 1–200; `page_token` opaque, passed through untouched |
| `PATCH /v1/shipments/{id}/status` | The request body is unspecified | Body is `{"status": "<target>"}`. The legal-transition table is not expressed here at all — it belongs to `aegis-shipment` |
| `GET /metrics` | Named, but the exposition format is undecided and no crate is chosen | Returns `501` with the standard error body. Not implemented; flagged, not invented |
| `429 Too Many Requests` | Not mentioned in the design at all, so it is unclear whether the edge is meant to limit | **Not documented and not implemented.** An earlier draft of this contract listed 429 on every operation; it was removed, because documenting a status the service cannot produce is a false promise. The contract test asserts 429 stays absent until a limiter exists |
| Error body | Not specified anywhere | One `Error` schema: `code`, `request_id`, optional fixed-vocabulary `message`. See `docs/ERRORS.md` |

## 3. Endpoints this build deliberately does not add

No endpoint outside the `DATA_AND_MESSAGING.md` table exists. There is no token
endpoint (ADR-0004 item 4), no admin route, and no health route beyond the three
named. `tests/contract.rs` fails if a route exists that the document does not
describe, in either direction.

## 4. Where this edge deliberately does not decide

- **No status transition rules.** `PATCH .../status` forwards the target status.
  When the domain service answers "rejected", the edge maps that to `409` and
  renders the reason string the domain service supplied. The edge contains no
  enum comparison that decides whether a transition is legal.
- **No uniqueness enforcement.** The `Idempotency-Key` is bounded in length and
  forwarded; uniqueness is a database constraint in `aegis-shipment`.
- **No read cache.** `DATA_AND_MESSAGING.md` section 5 places a Valkey cache in
  front of `GET /v1/shipments/{id}`. Adding a cache client would violate the
  `AGENTS.md` prohibition for this repository, so no cache exists in AEGIS-054.
  If the cache experiment needs one, that is a change request against ADR-0004
  and `AGENTS.md`, not a quiet addition here.
- **No rate limiting.** No limiter is installed, and which component limits is
  undecided (edge versus gateway in `aegis-gitops`). Consequently `429` is absent
  from the contract rather than documented as a shape with nothing behind it. When
  a limiter lands it adds the variant, the shared response and the test entry
  together.

## 5. Gaps that reconciling against the canonical proto exposed

These were found by compiling this edge against the canonical contract rather than
against its own copy. Both need a contract change in `aegis-project`; neither was
resolved by guessing in this repository.

### 5.1 The canonical `CreateShipmentRequest` requires a `reference` the REST API does not collect

The canonical proto is:

```protobuf
message CreateShipmentRequest {
  string reference = 1;   // unique, opaque
  string origin = 2;
  string destination = 3;
  string idempotency_key = 4;
}
```

The external `CreateShipment` request body in `openapi.yaml` has `origin` and
`destination` only. A client therefore never supplies a `reference`, and the edge
has nothing to forward. This build sends an empty string and does **not** mint one:
inventing a reference would make the edge decide a domain value, and the domain
service owns uniqueness.

**Consequence, stated plainly:** against a real `aegis-shipment`, a create through
this edge will very likely fail on the reference's uniqueness or non-empty
constraint. The integration suite that would prove it needs a live PostgreSQL and
is labelled and ignored (`tests/integration_shipment.rs`), so this is a known
incompatibility, not a tested failure.

**Options for the contract change**, in preference order:

1. add `reference` to the external `CreateShipment` request schema as a required
   client-supplied field (keeps both contracts honest, additive);
2. have the domain service derive `reference` when it is empty (a domain change,
   not an edge change);
3. drop `reference` from the canonical proto if it is not part of the create call.

### 5.2 The canonical `AdvanceStatusResponse` carries no rejection detail

This edge maps a rejected transition to `409 Conflict`. The canonical proto has no
`rejected` or `TransitionRejection` message, so there is no machine-readable reason
to render and the response body's reason is generic. The status code still carries
the outcome because `aegis-shipment` returns `FAILED_PRECONDITION` for an illegal
transition and `upstream.rs` maps that to `409`.

The local copy this repository used to carry had `TransitionRejection` with a
`reason` field. That was one repository's invention and is **not** in the canonical
contract, so it is gone rather than re-added here. Restoring a reason string is an
additive contract change (a new message field), which ADR-0003 permits within the
major version.
