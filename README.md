# aegis-api

The external REST edge of Project Aegis: authenticates every request, validates it, and calls the shipment domain service over gRPC.

**Status: scaffold only.** No application code exists. The first implementation task is unapproved (see `aegis-project/coordination/tasks.yaml` → `AEGIS-054`).

## Responsibility

This service owns:

- the external HTTP contract (OpenAPI), implemented as defined in `aegis-project/contracts/openapi/`;
- authentication enforcement — signature, `iss`, `aud`, `exp`, `nbf`, pinned algorithm;
- request validation, idempotency keys and error shaping;
- the gRPC client, with deadlines and trace propagation;
- its own image build and CI.

It does **not** own:

- domain rules or state transitions (those live in `aegis-shipment`);
- database access (it has no database);
- ingress, TLS or exposure (that is `aegis-gitops`).

The rule that keeps this boundary honest: if you find yourself writing `if status == "delivered"` in this repository, the logic belongs in the domain service.

## Planned endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/v1/shipments` | create, idempotent on `Idempotency-Key` |
| `GET` | `/v1/shipments/{id}` | read one |
| `GET` | `/v1/shipments/{id}/events` | tracking timeline, paginated |
| `PATCH` | `/v1/shipments/{id}/status` | advance status |
| `GET` | `/healthz` `/readyz` `/metrics` | probes and telemetry |

## Stack

Rust: Axum, Tonic, Tokio, `tracing` + OpenTelemetry. Chosen in `aegis-project/docs/adr/0004-application-runtime-topology.md` (Proposed).

## Verification

Nothing is verified yet. Once code exists:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Do not record a command here as verified until it has been run and its output captured.

## Canonical context

Requirements, decisions, contracts and the task registry live in [aegis-project](https://github.com/zenops-labs/aegis-project). This repository's README is a summary, not the source of truth.

- Requirements: `docs/REQUIREMENTS.md`
- Decisions: `docs/DECISIONS.md`
- Data and messaging design: `docs/architecture/DATA_AND_MESSAGING.md`
- Definition of done: `docs/SCOPE_AND_ACCEPTANCE.md`

## Licence

Apache-2.0. See `LICENSE` and `NOTICE`.
