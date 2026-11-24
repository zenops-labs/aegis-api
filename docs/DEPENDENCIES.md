# Dependencies and licences

**Status:** Draft. **Next action:** re-check licences with `cargo deny` once
AEGIS-056 adds the supply-chain pipeline; that tool is not installed and was not
run for this task.

Each row is a direct dependency declared in `Cargo.toml`. Licences were read from
the crate metadata in the local registry index (`cargo info <crate>`), not assumed.

| Crate | Version | Licence | Why it is here |
| --- | --- | --- | --- |
| `axum` | 0.8 | MIT | HTTP server and routing. ADR-0004 names it explicitly. |
| `jsonwebtoken` | 12 | MIT | JWT signature and claim validation with an explicit algorithm. |
| `opentelemetry` | 0.33 | Apache-2.0 | Trace API so spans are emitted through one abstraction. |
| `opentelemetry_sdk` | 0.33 | Apache-2.0 | Trace provider and span export for local runs. |
| `prost` | 0.14 | Apache-2.0 | Protobuf message runtime used by the generated gRPC types. |
| `prost-types` | 0.14 | Apache-2.0 | `google.protobuf.Timestamp` in the generated code. |
| `serde` | 1 | MIT OR Apache-2.0 | Derive for the request and response bodies. |
| `serde_json` | 1 | MIT OR Apache-2.0 | JSON encoding, including the event payload passthrough. |
| `thiserror` | 2 | MIT OR Apache-2.0 | Error enums that carry a deliberate status-code mapping. |
| `tokio` | 1 | MIT | Async runtime. ADR-0004 names it explicitly. |
| `tonic` | 0.14 | MIT | gRPC client to `aegis-shipment`. ADR-0004 names it explicitly. |
| `tonic-prost` | 0.14 | MIT | Codec required by the generated client stubs. |
| `tower-http` | 0.7 | MIT | Request-id and trace layers. |
| `tracing` | 0.1 | MIT | Structured logs correlated with trace ids. |
| `tracing-subscriber` | 0.3 | MIT | Log output and filtering. |
| `uuid` | 1 | Apache-2.0 OR MIT | Request ids. |

Build-only:

| Crate | Version | Licence | Why it is here |
| --- | --- | --- | --- |
| `tonic-prost-build` | 0.14 | MIT | Compiles `contracts/proto/shipment.proto` at build time. |

Test-only:

| Crate | Version | Licence | Why it is here |
| --- | --- | --- | --- |
| `http-body-util` | 0.1 | MIT | Reading response bodies in the router tests. |
| `tower` | 0.5 | MIT | `oneshot` for driving the router without a socket. |

## Deliberate exclusions

- **No database client** (`sqlx`, `tokio-postgres`, `redis`, `deadpool`). Hard
  rule in `AGENTS.md`; the service owns no database.
- **No cache client.** See `docs/CONTRACT_GAPS.md` section 3.
- **No metrics exporter.** No exposition format is chosen, so `GET /metrics`
  returns `501` rather than a metrics stack with a guessed shape.
- **No OpenTelemetry OTLP exporter.** Trace context is propagated as W3C
  `traceparent` and rendered to `tracing`; shipping spans to a collector needs a
  collector to exist, which is AEGIS-060. Adding the exporter without a receiver
  would be dead weight this task cannot verify.
- **No `async-trait`.** `tonic` 0.14 generates native async traits.
- **No `anyhow` in the request path.** Errors are typed so that each one maps to a
  status code at a single place.
