# Agent instructions — aegis-api

This repository owns the Rust REST edge service for Project Aegis. It contains **no application code yet**; do not start implementing until the task is approved.

## Before you write anything

1. Read `aegis-project/coordination/APPROVALS.md`. If this work is not `Approved`, stop.
2. Read `aegis-project/docs/architecture/DATA_AND_MESSAGING.md` for the API surface and `aegis-project/contracts/openapi/` for the contract.
3. Read `aegis-project/docs/DECISIONS.md` and `docs/adr/0004-application-runtime-topology.md`.

## Boundaries

You may:

- write Rust code, tests and documentation in this repository;
- add dependencies, recording each new one with its licence in the PR.

You may not:

- implement domain rules or status transitions — those belong in `aegis-shipment`;
- add a database or a cache client to this service;
- commit credentials, tokens or `.env` files;
- change CI to skip a security scan or weaken a policy;
- touch another repository.

## Stack (proposed, not yet approved)

Axum, Tonic, Tokio, `tracing` + `opentelemetry-*`. Rust edition and toolchain pin will be recorded in `rust-toolchain.toml` when the first implementation task starts.

## Conventions

- Explicit types over inference where it aids reading.
- Comments explain non-obvious reasoning, never restate code.
- No `unwrap()` in a request path. Every error maps to a deliberate status code.
- No stack traces or internal error strings in an HTTP response. A `request_id` only.
- Parameterised SQL is irrelevant here because this service has no database — if that changes, the design is wrong.

## Testing

Deterministic unit tests first, then contract tests against the pinned OpenAPI and protobuf. Integration tests that need the domain service belong in a labelled suite and must state their dependencies.

## Handoff

Record what you changed, the commands you ran with their output, and the next action in the PR body. A claim without a command is not evidence.
