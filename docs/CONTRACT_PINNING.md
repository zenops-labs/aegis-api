# How this repository pins the canonical contract

**Status:** `Implemented`, with one limitation recorded below. **Next action:**
re-run `scripts/verify-contract-pin.sh` after any contract bump.

`aegis-project/contracts/` is the single source of truth (ADR-0003 rule 1). This
repository builds against **vendored copies** of two files and proves they are the
pinned revision, byte for byte.

| File | Producer | Why the edge needs it |
| --- | --- | --- |
| `contracts/openapi/openapi.yaml` | `aegis-api` | the external REST contract and the contract tests |
| `contracts/proto/aegis/shipment/v1/shipment.proto` | `aegis-shipment` | the gRPC client, generated in `build.rs` |

`contracts/events/` is deliberately **not** present: the edge neither produces nor
consumes events.

## The pin

`contracts/PINNED_CONTRACT` records the `aegis-project` commit and the file list.
`scripts/verify-contract-pin.sh` recomputes the SHA-256 of each vendored file and
of the same file at that commit, and exits non-zero on any difference.

```bash
# a clone of aegis-project beside this repository, or AEGIS_PROJECT_DIR set
./scripts/verify-contract-pin.sh
```

The check runs in CI as the `contract-pin` job, before the build.

## Why vendoring plus a checksum, and not something else

ADR-0003 rules it out and rules it in; the choice is between the options it leaves:

| Option | Verdict |
| --- | --- |
| `path = "../aegis-project/contracts"` in `Cargo.toml` | **Forbidden** by rule 2: a relative path across repositories. It also only works when someone happens to have both checkouts side by side, so it would pass locally and fail in CI. |
| Git submodule | **Forbidden** by rule 7. |
| Fetch the contract in `build.rs` | Makes a network call part of every `cargo build`, including offline and in a sandbox. A build that needs the network is not reproducible. |
| A published crate or a package registry | A new trust boundary and a publishing step, for two files. ADR-0003 considered it and deferred it. |
| **Vendored copy + pinned commit + checksum check** | **Chosen.** It builds offline, works in CI, and the checksum makes the copy a pin rather than a second source of truth. |

The cost is honest and small: the vendored copy can still be edited locally, and a
reviewer can be shown a green build with a modified contract. What stops that is the
`contract-pin` job that must pass alongside the build. **It is a check, not a
pre-commit hook**, so a local build alone proves nothing about the pin. That is why
the job is separate and required rather than folded into `cargo test`.

## Two verification routes, one comparison

The script reads the canonical files by one of two routes depending on what exists:

1. **Repository on disk** (`AEGIS_PROJECT_DIR`, or `../aegis-project`). Reads the
   blob at the pinned commit with `git cat-file`. No checkout and no network.
2. **Repository absent.** Clones it shallow and fetches the single pinned commit.
   This is the CI route, where no sibling checkout exists.

Both feed the same SHA-256 comparison, so neither is a weaker check.

## Limitation, recorded rather than hidden

The pinned commit `8333673` existed **only in local history** when this pin was
written: `aegis-project` had not been pushed with `contracts/`. Verified
directly:

```
$ git fetch <origin> 8333673f518ce266792c31f3890edc64c6d37068
fatal: remote error: upload-pack: not our ref 8333673f518ce266792c31f3890edc64c6d37068
```

So route 2 — the CI route — **cannot succeed today**, and the workflow that uses it
has never been executed. Only route 1 has been run, and only locally. Once
`aegis-project` is pushed with `contracts/`, route 2 becomes testable; until then the
`contract-pin` job is written but unproven.

## Bumping the pin

1. Change the contract in `aegis-project` first (ADR-0003 rule 6: contract,
   producer, consumer, GitOps).
2. Copy the changed files over the vendored copies. Do not merge by hand.
3. Update `commit=` in `contracts/PINNED_CONTRACT` in the same commit.
4. `./scripts/verify-contract-pin.sh` must print `OK`.

Never edit a vendored file without moving the pin: that is the one failure this
arrangement is designed to make visible.
