# Contract gaps found while implementing AEGIS-054

**Status:** Draft. **Next action:** the gaps in section 1 need a decision in
`aegis-project`; sections 2 and 3 need a decision only if the owner disagrees with
the provisional answer recorded here.

`syntax: "proto3"`, `aegis.shipment.v1`.

## 1. `aegis-project/contracts/` does not exist

`coordination/repositories.yaml` lists three contract paths as the authoritative
copies:

```
aegis-project/contracts/openapi
aegis-project/contracts/proto
aegis-project/contracts/events
```

None of them exists in `aegis-project` at the commit this task started from, and
nothing under `contracts/` was found anywhere in that repository. ADR-0003 says
"one source of truth; no copy is authoritative" — but there is no copy.

**What was done instead, and why.** An edge with no contract cannot be built or
tested, so this repository carries a pinned pair:

- `contracts/openapi/openapi.yaml` — producer `aegis-api`, derived from the
  endpoint table in `docs/architecture/DATA_AND_MESSAGING.md` section 2.
- `contracts/proto/shipment.proto` — the client view of `aegis-shipment`'s gRPC
  service, derived from the RPC names in the same section.

ADR-0003 forbids resolving a contract across repositories at build time, so the
copy is inside this repository and the build reads it from `contracts/proto/`.
**This is an assumption, not a decision.** When `aegis-project` publishes the
canonical contracts:

1. the file here becomes a pin of that revision and is not edited independently;
2. `contracts/events/` stays out of this repository entirely — the edge neither
   produces nor consumes events;
3. this section is deleted and the version recorded in
   `coordination/repositories.yaml` under `tested_combination`.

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
