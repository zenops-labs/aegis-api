# Building the image

**Status:** `Verified` 2026-11-25. Next action: replace the placeholder digest in `aegis-gitops` with the real identifier.

```bash
docker build --platform linux/arm64 -t aegis-api:local .
docker images aegis-api:local --format '{{.Size}}'   # 56MB
```

Multi-stage: `rust:1.97-bookworm` pinned by digest, then
`gcr.io/distroless/cc-debian12:nonroot` pinned by digest. No shell in the final
image, uid 65532 to match the manifest's `runAsUser`.

Only `aegis-api` is built. The second binary in this repository,
`aegis-token-fixture`, can mint tokens and must never ship: a fixture generator
in a production image is a token-minting endpoint waiting to be found.

## Getting it into the local cluster

The `aegis` k3d cluster has **no registry attached**, so `k3d image import` is
the only route:

```bash
k3d image import aegis-api:local -c aegis
```

With import and no registry push there is **no `RepoDigest`**. A digest is
assigned by a registry on push; an imported image is resolved from the node's
image store by name. Inventing a digest would be a lie, so the image is
referenced as `aegis-api:local` with `imagePullPolicy: IfNotPresent` for local
verification.

## Configuration the container requires

The binary validates its environment and exits non-zero rather than starting
half-configured. `LISTEN_ADDR`, `SHIPMENT_GRPC_ENDPOINT`, `JWT_ALGORITHM`,
`JWT_KEY`, `JWT_ISSUER`, `JWT_AUDIENCE` are all required. A symmetric key is
refused outside local fixture mode, which is deliberate: `SymmetricKeyInNonLocalMode`
is the guard working.

## On AWS

A real ECR push assigns the digest that belongs in `aegis-gitops`:

```bash
docker tag aegis-api:local "$ECR/aegis-api:$GIT_SHA"
docker push "$ECR/aegis-api:$GIT_SHA"
docker inspect --format '{{index .RepoDigests 0}}' "$ECR/aegis-api:$GIT_SHA"
```

Signing is **Deferred, not implemented**. `cosign` is absent.
