# Evidence for AEGIS-054

**Status:** Verified, with the exceptions named below. **Next action:** none for
this task.

Every command here was run on 2026-11-24 in the `aegis-api` worktree, with
`rustc 1.97.1` and `cargo 1.97.1` from the pin in `rust-toolchain.toml`.

## Build and lint

| Command | Exit | Result |
| --- | --- | --- |
| `cargo build` | 0 | `Finished dev profile` |
| `cargo clippy --all-targets -- -D warnings` | 0 | `Finished`; no warnings |
| `cargo fmt --check` | 0 | no diff |

## Tests

```text
$ cargo test
     Running unittests src/lib.rs
test result: ok. 11 passed; 0 failed; 0 ignored

     Running unittests src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored

     Running unittests src/bin/token_fixture.rs
test result: ok. 0 passed; 0 failed; 0 ignored

     Running tests/contract.rs
test result: ok. 9 passed; 0 failed; 0 ignored

     Running tests/errors_and_traces.rs
test result: ok. 18 passed; 0 failed; 0 ignored

     Running tests/integration_shipment.rs
test result: ok. 0 passed; 0 failed; 4 ignored

     Running tests/jwt_validation.rs
test result: ok. 21 passed; 0 failed; 0 ignored

   Doc-tests aegis_api
test result: ok. 0 passed; 0 failed; 0 ignored
```

**59 tests passed, 0 failed, 4 ignored.** Exit status 0.

The 4 ignored tests are `tests/integration_shipment.rs`. They need a running
`aegis-shipment`; none exists in this environment, so **they were not executed**
and prove nothing. Run them with:

```bash
SHIPMENT_GRPC_ENDPOINT=http://127.0.0.1:50051 \
  cargo test --test integration_shipment -- --ignored --test-threads=1
```

## What the tests prove, and how

- **JWT (`tests/jwt_validation.rs`, 21).** Valid token accepted; expired; not yet
  valid; missing `exp`; wrong audience; absent audience; wrong issuer; `alg: none`
  with an empty and with a junk signature; tampered signature; tampered payload;
  token signed with a different secret; **HS256 token presented to an RS256
  validator (algorithm confusion) using the RSA public key as the HMAC secret**;
  malformed headers; case-insensitive scheme; broken structure; empty subject.
  Time is a `ManualClock`, so nothing sleeps and nothing is flaky.
- **Contract (`tests/contract.rs`, 9).** The pinned OpenAPI document and the router
  agree in both directions; every documented error status has a producing variant
  and every emitted `code` is documented; the proto status enum and the external
  status enum agree value-for-value, and `Unspecified`/out-of-range map to `None`.
- **Errors and traces (`tests/errors_and_traces.rs`, 18).** Real router, real
  responses. Bodies are asserted for absence of leaked detail, not just for status.
- **Config (5, inside `src/config.rs`).** Missing variable, unknown algorithm,
  symmetric key refused outside fixture mode, accepted in fixture mode.

### The negative cases were checked to be real negatives

A test that passes for the wrong reason is worse than no test, so two were
deliberately broken to confirm they fail:

| Mutation | Result |
| --- | --- |
| Remove the `require_bearer_auth` route layer | 4 tests fail; unauthenticated requests reached handlers |
| Stop rewriting `request_id` in the response body | the regression test fails with the exact `"request_id":""` body |

Both were restored; the suite above is from the restored tree.

## Manual verification against the running binary

The server was started with a fixture token and called with `curl`; every status
and body in `docs/ERRORS.md` marked as observed came from this run.

Not observed end to end: **502** and **504**. They need a domain service that
answers badly or slowly, and there is none. They are mapped and unit-tested only.

## Not run, and why

| Check | Why |
| --- | --- |
| `tests/integration_shipment.rs` | needs a running `aegis-shipment` |
| Load, idle-RSS and p95 (ADR-0004 validation) | needs a cluster; AEGIS-060 is unapproved |
| `cargo deny`, SBOM, image build | AEGIS-056 is unapproved; no image is built |

## One environment incident, recorded

Adding `rust-toolchain.toml` caused rustup to re-add components to the shared
`1.97.1` toolchain. A concurrent agent working in `aegis-shipment` was installing
components into the **same rustup home** at the same time, and the two collided,
leaving `~/.rustup/toolchains/1.97.1-aarch64-apple-darwin` partially removed
(`rustc`, `clippy`, `rustfmt` binaries gone).

This was repaired with `rustup toolchain install 1.97.1 --profile minimal
--component clippy,rustfmt`, and verified:

```text
$ rustc --version --          1.97.1 (8bab26f4f 2026-07-14)
$ cargo --version             1.97.1 (c980f4866 2026-06-30)
$ cargo clippy --version      0.1.97 (8bab26f4f6 2026-07-14)
$ cargo fmt --version         1.9.0-stable (8bab26f4f6 2026-07-14)
```

The lesson for the next person: **rustup is shared state across this workspace.**
Two agents installing toolchains at once will corrupt it. Serialise the operation,
or have only one thread change the toolchain.
