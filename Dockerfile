# syntax=docker/dockerfile:1.7
#
# The image for `aegis-api`. AEGIS-067.
#
# Two stages and nothing else. The builder compiles one binary; the runtime is
# distroless `cc-debian12:nonroot`, which has no shell, no package manager and a
# default user of 65532. That is why the pod's `runAsUser: 65532` in
# aegis-gitops and this file's `USER 65532:65532` agree: they are the same
# account, and an image whose user disagreed with the manifest would fail at
# start-up with a permission error rather than a build error.
#
# Base images are pinned by digest, not tag. A tag is mutable, so `rust:1.97`
# would silently become a different compiler between two builds of the same
# commit. The tag is kept beside the digest for a human reader; the digest is
# what the builder resolves.
#
# Why not a cache mount on /usr/local/cargo: this image is built on a laptop and
# later in CI, and a BuildKit cache mount would make the two builds differ in
# ways that are hard to see. Build speed here is a few minutes and correctness
# matters more; a cache is a later, deliberate change.

# --------------------------------------------------------------------------- build
FROM rust:1.97-bookworm@sha256:6e957ef098dcc77d33e310261e4ed5843bb108d5c3b5dc2b476cbc8b6caf53fa AS builder

# `--locked` everywhere below: Cargo.lock is the reviewed set of versions, and a
# build that resolves its own would compile something nobody reviewed.
#
# The build needs a protobuf compiler. `protoc-bin-vendored` is not used; the
# Debian package is pinned by the bookworm suite this base image is on.
RUN apt-get update \
 && apt-get install --no-install-recommends --yes protobuf-compiler \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /src

# Copy the manifests first so the dependency layer is cached across source
# edits. Cargo needs a target to build; the stub source lets `cargo build`
# resolve and compile the dependency tree before the real code arrives.
COPY Cargo.toml Cargo.lock rust-toolchain.toml build.rs ./
COPY contracts ./contracts
COPY src ./src

# Only the server binary. The other binary in this package,
# `aegis-token-fixture`, can mint a token and must never ship: a fixture
# generator in a production image is a token-minting endpoint waiting for
# someone to find it.
RUN cargo build --release --locked --bin aegis-api

# -------------------------------------------------------------------------- runtime
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9ae6393649d0c55122c66fe6d4803b0d85b2d7b60b2b09b690ce80c086f40a83

# The digest above is distroless `cc-debian12:nonroot`, whose `/etc/passwd`
# already defines the nonroot user as 65532:65532. COPY into an absolute path
# owned by that uid, so the process needs no write access at run time: the
# service writes no files, and a read-only root filesystem in the manifest stays
# possible.
COPY --from=builder --chown=65532:65532 /src/target/release/aegis-api /usr/local/bin/aegis-api

USER 65532:65532

# 8080 is the port the manifest and docs/architecture/DATA_AND_MESSAGING.md use.
# EXPOSE is documentation; the manifest's containerPort is what the Service uses.
EXPOSE 8080

# No HEALTHCHECK. Probes belong to the orchestration layer, which can distinguish
# readiness from liveness; a Docker-embedded healthcheck would be a second,
# disagreeing definition of health.

# `exec` form so the binary is PID 1 and receives SIGTERM directly. With the
# shell form the signal would go to a shell that has never heard of SIGTERM, and
# graceful drain would silently never run.
ENTRYPOINT ["/usr/local/bin/aegis-api"]
