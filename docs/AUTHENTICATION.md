# Authentication

**Status:** Confirmed for this build. **Next action:** none until a real key source
is chosen in `aegis-gitops`.

## What is checked, and in what order

1. `Authorization` header is present and starts with `Bearer` (case-insensitive).
2. The token's header parses, and its `alg` **equals the one configured**. This is
   the pin; a mismatch is refused before any cryptographic work.
3. The signature verifies with exactly one algorithm, the pinned one.
4. `exp` is present and in the future (with leeway).
5. `nbf`, if present, is in the past (with leeway).
6. `iss` equals the configured issuer.
7. `aud` contains the configured audience — string or array form.
8. `sub` is present and non-empty.

Steps 4, 5, 6 and 8 are re-checked against a caller-supplied clock after the
library has run, so the refusal reason is exact and the tests can move time
instead of sleeping.

## Why the algorithm is pinned

An algorithm-confusion attack works like this:

1. The service is configured for RS256 and holds an RSA public key. Public keys
   are public by definition.
2. The attacker mints a token with `"alg":"HS256"` and signs it with HMAC-SHA256,
   **using the RSA public key bytes as the shared secret**.
3. A validator that reads the algorithm from the token and dispatches on it
   verifies the HMAC with the same public key bytes. The signature is valid.
4. The token is accepted. The attacker has forged an identity.

`alg: none` is the same class of bug in a cruder form.

The defence here has two layers, both present:

- The algorithm is a closed enum in configuration (`JwtAlgorithm`), never a
  string read from the token. There is no code path where the token influences
  which verifier is chosen.
- `jsonwebtoken` is told the single permitted algorithm in `Validation`, and the
  parsed header's `alg` is compared to it explicitly before decoding.

The test
`rejects_algorithm_confusion_from_hs256_against_an_rs256_configuration` performs
the attack against a real 2048-bit RSA key and asserts rejection.

### One behaviour worth knowing

`jsonwebtoken`'s `Algorithm` enum has **no `None` variant**, so a token with
`"alg":"none"` fails to deserialise its header and is refused as `Malformed`
before our pin is consulted. That is a rejection at the right moment, and the test
asserts the actual mechanism rather than a hoped-for one, so a library change that
loosened this would fail loudly.

## Tokens are short-lived

- `exp` is **required**. A token with no expiry is refused (`MissingClaim`).
- The fixture generator caps `--ttl` at 3600 seconds.
- Leeway is 30 seconds by default (`JWT_LEEWAY_SECS`) and can be set to 0. Leeway
  is how an expired token keeps working, so it is deliberately small.

## No token-minting endpoint

There is no route in `contracts/openapi/openapi.yaml` that issues a token, and
none in the router. This is ADR-0004 item 4, and the reasoning is worth keeping:
an endpoint that mints tokens is an authentication bypass waiting for a
misconfiguration — one wrong ingress rule and anonymous callers become
authenticated ones.

## The fixture generator

`src/bin/token_fixture.rs` builds into `aegis-token-fixture`. It:

- reads `JWT_ALGORITHM`, `JWT_KEY`, `JWT_ISSUER`, `JWT_AUDIENCE` from the
  environment;
- prints **one token to stdout** and exits;
- **never opens a socket**, so it cannot be reached over HTTP by construction, not
  by configuration;
- refuses a `--ttl` outside 1–3600 seconds, and a missing or empty `--subject`.

```bash
JWT_ALGORITHM=HS256 JWT_KEY='fixture-only-secret' JWT_ISSUER='https://issuer.aegis.test' \
JWT_AUDIENCE='aegis-api' cargo run --bin aegis-token-fixture -- --subject alice --ttl 300
```

It is a separate binary in the same repository, not a module in the server: the
server binary contains no signing code at all, so it cannot be made to mint a
token by a flag or an environment variable.

## Configuration refusals, at start-up

The service will not start if:

- `JWT_ALGORITHM` is anything but `RS256` or `HS256`;
- `JWT_ALGORITHM=HS256` and `AEGIS_LOCAL_FIXTURE_MODE` is not set — a symmetric
  key in a non-fixture deployment is refused outright;
- the algorithm and key form disagree;
- a required variable is missing;
- the configured RSA key does not parse.

A service that cannot validate tokens must not accept traffic, so these are
start-up failures rather than per-request ones. `Config`'s `Debug` implementation
redacts the key material.
