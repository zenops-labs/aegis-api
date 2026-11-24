# Error-to-status mapping

**Status:** Confirmed for this build. **Next action:** re-run the contract test in
`tests/contract.rs` whenever a variant is added; it fails if a variant is not
mapped or a documented status has no producer.

Every error a client can receive comes from one enum in `src/error.rs`. The status
code is chosen in `ApiError::classify` and nowhere else, so a handler cannot invent
one.

## The table

| Situation | Variant | Status | `code` | Body `message` |
| --- | --- | --- | --- | --- |
| No `Authorization`, or not `Bearer` | `Unauthenticated` | 401 | `unauthorized` | "the bearer token was not accepted" |
| Token fails signature, `iss`, `aud`, `exp`, `nbf`, or pins wrong | `Unauthenticated` | 401 | `unauthorized` | "the bearer token was not accepted" |
| Path `id` is not a UUID; `page_size` out of range | `BadRequest` | 400 | `bad_request` | fixed sentence naming the field |
| Domain service says the shipment is absent | `NotFound` | 404 | `not_found` | "no shipment with that identifier exists" |
| Unknown path | `NotFound` | 404 | `not_found` | "no shipment with that identifier exists" |
| Domain service rejected the transition | `Conflict` | 409 | `conflict` | the domain service's own reason |
| Domain reported a conflict/abort on idempotency | `Conflict` | 409 | `conflict` | "the domain service reported a conflict" |
| Missing/empty/oversized `Idempotency-Key`, empty or long origin | `Unprocessable` | 422 | `unprocessable_entity` | fixed sentence naming the field |
| `GET /metrics` | `NotImplemented` | 501 | `not_implemented` | "this endpoint is reserved and not implemented" |
| Domain returned an unusable answer or unmapped error class | `BadGateway` | 502 | `bad_gateway` | fixed sentence; never the gRPC message |
| Domain service unreachable, or exhausted resources | `ServiceUnavailable` | 503 | `service_unavailable` | "the domain service is unreachable" |
| Deadline expired, or the call was cancelled | `GatewayTimeout` | 504 | `gateway_timeout` | "the domain service did not answer before the deadline" |
| A bug in this service; domain denied auth to the edge | `Internal` | 500 | `internal_error` | "an internal error occurred" |

## Why these split points

- **401 versus 403.** There is no 403. This service has one authorisation
  question — is the token valid — and no role model, so a 403 would be a fiction.
- **409 versus 400.** A rejected transition is 409: the request was well formed and
  the resource's state is what made it fail. A malformed body is 400. A missing
  required header is 422.
- **502 versus 503 versus 500.** These three carry the operational signal:
  - 503 means the dependency is not reachable — page whoever owns it;
  - 502 means it answered with something unusable — a contract or version problem;
  - 500 means this service has a bug.
  Collapsing them destroys the distinction an operator needs at 3 a.m.
- **504 versus 503.** A timeout means the dependency was reachable but slow, which
  is a different response (raise a limit) from "it is not there".

## What the body contains

```json
{"code":"service_unavailable","request_id":"9d8d30e4f92b41bb865ec53e6ba169e0","message":"the domain service is unreachable"}
```

- `code` — stable, enumerated in the OpenAPI document. Safe to branch on. Additive
  only.
- `request_id` — the same value as the `X-Request-Id` header, and the trace id.
- `message` — a fixed sentence, except for two cases where a domain-owned sentence
  is relayed deliberately: a rejected transition (409) and an invalid-argument
  answer (400/422). Those are written for a client by the domain service.

**Never present:** a stack trace, a panic message, an internal type or module name,
an upstream gRPC status message, a hostname, a SQL fragment, or which specific
claim failed validation.

The last one is deliberate. A body saying "signature failed but audience matched"
is an oracle that makes forging measurable. The reason is logged with the `error`
field and stays there.

## How this was verified

Not by reading the code. The service was started and its responses inspected with
`curl`:

| Request | Status | Body |
| --- | --- | --- |
| `GET /v1/shipments/...` with no token | 401 | `{"code":"unauthorized","request_id":"8020…","message":"the bearer token was not accepted"}` |
| same with `Authorization: Bearer garbage` | 401 | identical shape; no claim named |
| `GET /v1/shipments/nope` with a valid token | 400 | `{"code":"bad_request","request_id":"b548…","message":"the shipment id is not a UUID"}` |
| `GET /v1/shipments/00000000-…` with a valid token, no shipment service | 503 | `{"code":"service_unavailable","request_id":"9d8d…","message":"the domain service is unreachable"}` |
| `GET /metrics` | 501 | `{"code":"not_implemented",…}` |
| `GET /v1/nope` | 404 | `{"code":"not_found",…}` |
| `GET /readyz` with no shipment service | 503 | `not ready` |
| `GET /healthz` with no shipment service | 200 | `ok` |

502 and 504 are mapped and unit-tested but were **not observed end to end**,
because they need a domain service that answers badly or slowly. Stated here so
that nobody reads the table as fully demonstrated.

## No 429

`DATA_AND_MESSAGING.md` mentions no rate limiting for this service, and none is
implemented. An earlier draft of the contract documented 429; it was removed
rather than left as a promise the service cannot keep. The contract test asserts
that 429 stays out until a limiter exists.
