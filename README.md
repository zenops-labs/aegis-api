# aegis-api

The external REST edge of Project Aegis: authenticates every request, validates it, and calls the shipment domain service over gRPC.

**Status: implemented locally under AEGIS-054.** The service builds, is linted and
has a passing test suite; it is not deployed and no image has been built. What was
run, and what was not, is in `docs/EVIDENCE.md`. It has **not** been exercised
against a running `aegis-shipment`, because none exists yet.

## Responsibility

This service owns:

- the external HTTP contract (OpenAPI) — canonical in
  `aegis-project/contracts/openapi/openapi.yaml` and vendored here under a pinned
  commit; see `docs/CONTRACT_PINNING.md`;
- authentication enforcement — signature, `iss`, `aud`, `exp`, `nbf`, pinned
  algorithm (`docs/AUTHENTICATION.md`);
- request validation, idempotency-key forwarding and error shaping
  (`docs/ERRORS.md`);
- the gRPC client, with a deadline on every call and trace propagation;
- its own image build and CI. CI workflows exist (`.github/workflows/`); none has
  been executed on a runner yet, and no image is built.

It does **not** own:

- domain rules or state transitions (those live in `aegis-shipment`);
- database access (it has no database, and no cache client either);
- ingress, TLS or exposure (that is `aegis-gitops`).

The rule that keeps this boundary honest: if you find yourself writing
`if status == "delivered"` in this repository, the logic belongs in the domain
service.

## Endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/v1/shipments` | create, idempotent on `Idempotency-Key` (required) |
| `GET` | `/v1/shipments/{id}` | read one |
| `GET` | `/v1/shipments/{id}/events` | tracking timeline, paginated |
| `PATCH` | `/v1/shipments/{id}/status` | request a status; the domain service decides |
| `GET` | `/healthz` | liveness; checks no dependency |
| `GET` | `/readyz` | readiness; checks the domain service |
| `GET` | `/metrics` | reserved; returns 501 until an exposition format is chosen |

All except the last three require a bearer JWT.

## Layout

| Path | What it is |
| --- | --- |
| `src/jwt.rs` | validation with the algorithm pinned |
| `src/routes.rs` | the REST surface and the handlers |
| `src/error.rs` | the single error-to-status mapping |
| `src/upstream.rs` | the gRPC client, deadlines and trace metadata |
| `src/trace.rs` | W3C trace context and request ids |
| `src/bin/token_fixture.rs` | local token generator; never listens on a socket |
| `contracts/` | the vendored canonical OpenAPI and protobuf contracts, plus `PINNED_CONTRACT` naming the commit they were taken from |
| `scripts/verify-contract-pin.sh` | proves the vendored contracts are the pinned commit |
| `docs/` | authentication, errors, evidence, dependencies, contract gaps |

## Running it locally

The service refuses to start without a key and a token configuration; see
`docs/AUTHENTICATION.md`. A fixture run needs `AEGIS_LOCAL_FIXTURE_MODE=1`,
which is the only way an HS256 key is accepted.

```bash
cargo run --bin aegis-api
```

## Stack

Rust: Axum, Tonic, Tokio, `tracing` + OpenTelemetry. Chosen in
`aegis-project/docs/adr/0004-application-runtime-topology.md`, accepted
2026-11-25.

## Verification

These commands were run and their output recorded in `docs/EVIDENCE.md`:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`cargo test` reports 59 passed, 0 failed, 4 ignored. The four ignored tests need a
running `aegis-shipment` and have **not** been executed.

Do not record a command here as verified until it has been run and its output
captured.

## Canonical context

Requirements, decisions, contracts and the task registry live in [aegis-project](https://github.com/zenops-labs/aegis-project). This repository's README is a summary, not the source of truth.

- Requirements: `docs/REQUIREMENTS.md`
- Decisions: `docs/DECISIONS.md`
- Data and messaging design: `docs/architecture/DATA_AND_MESSAGING.md`
- Definition of done: `docs/SCOPE_AND_ACCEPTANCE.md`

## Licence

Apache-2.0. See `LICENSE` and `NOTICE`.
