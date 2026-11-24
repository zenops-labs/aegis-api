//! JWT validation, with the algorithm pinned.
//!
//! The threat this module is shaped to stop is **algorithm confusion**. A
//! validator that reads the algorithm out of the token header and trusts it lets
//! an attacker take the RSA *public* key — public by definition — and sign a
//! token with HMAC using that key as the shared secret (`alg: HS256`). The
//! signature verifies, so the token is accepted. The same trust lets `alg: none`
//! through in naive implementations.
//!
//! The defence is structural, not a checklist: the algorithm is fixed in
//! configuration, `jsonwebtoken` is told exactly that one algorithm, and the
//! token's own `alg` header is compared against it and rejected on any mismatch
//! before any signature work happens. A token can never choose its own verifier.

use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::config::{JwtAlgorithm, JwtConfig, JwtKey};

/// Claims the edge reads. Unknown claims are ignored, which is what makes the
/// token contract additive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// Subject: the caller's identity. Present in every token the edge accepts,
    /// so it is not an `Option`.
    pub sub: String,
    #[serde(default)]
    pub iss: Option<String>,
    #[serde(default)]
    pub aud: Option<Audience>,
    #[serde(default)]
    pub exp: Option<i64>,
    #[serde(default)]
    pub nbf: Option<i64>,
}

/// `aud` may be a string or an array per RFC 7519. Both forms are accepted, and
/// the validation below requires the configured audience to be one of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn contains(&self, expected: &str) -> bool {
        match self {
            Self::One(v) => v == expected,
            Self::Many(vs) => vs.iter().any(|v| v == expected),
        }
    }
}

/// Why a token was refused.
///
/// Every variant maps to `401` at the HTTP layer. The distinction is kept for
/// logs and for tests, not for the client: a response that says "your signature
/// was wrong but your audience was right" is an oracle. The client learns only
/// that the token was not acceptable.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JwtError {
    #[error("missing or malformed Authorization header")]
    MalformedAuthorization,
    #[error("the token header names an algorithm the edge does not accept")]
    UnexpectedAlgorithm,
    #[error("the signature did not verify")]
    InvalidSignature,
    #[error("the token has expired")]
    Expired,
    #[error("the token is not yet valid")]
    NotYetValid,
    #[error("the issuer does not match")]
    WrongIssuer,
    #[error("the audience does not match")]
    WrongAudience,
    #[error("the token shape is not a JWT this edge understands")]
    Malformed,
    #[error("the token is missing a required claim")]
    MissingClaim,
}

/// Public, per-request description of the caller once a token has been accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub subject: String,
}

pub struct JwtValidator {
    decoding_key: DecodingKey,
    /// The one algorithm this instance will accept.
    algorithm: JwtAlgorithm,
    issuer: String,
    audience: String,
    leeway_secs: u64,
}

impl JwtValidator {
    /// Build a validator. The key is parsed here, at start-up, so a malformed key
    /// fails the process rather than every request.
    pub fn new(config: &JwtConfig) -> Result<Self, JwtSetupError> {
        let (decoding_key, algorithm): (DecodingKey, JwtAlgorithm) =
            match (&config.key, config.algorithm) {
                (JwtKey::RsaPem(pem), JwtAlgorithm::Rs256) => {
                    let key: DecodingKey = DecodingKey::from_rsa_pem(pem)
                        .map_err(|e| JwtSetupError::InvalidKey(e.to_string()))?;
                    (key, JwtAlgorithm::Rs256)
                }
                (JwtKey::HmacSecret(secret), JwtAlgorithm::Hs256) => {
                    let key: DecodingKey = DecodingKey::from_secret(secret).map_err(
                        |e: jsonwebtoken::errors::Error| JwtSetupError::InvalidKey(e.to_string()),
                    )?;
                    (key, JwtAlgorithm::Hs256)
                }
                // Config refuses these combinations; reaching this arm means the
                // type invariant was broken by a future edit, so it is a setup error
                // and not a silent fallback.
                _ => return Err(JwtSetupError::AlgorithmKeyMismatch),
            };

        Ok(Self {
            decoding_key,
            algorithm,
            issuer: config.issuer.clone(),
            audience: config.audience.clone(),
            leeway_secs: config.leeway_secs,
        })
    }

    pub fn algorithm(&self) -> JwtAlgorithm {
        self.algorithm
    }

    /// Strip and parse `Authorization: Bearer <token>`.
    pub fn bearer_from_header(header: Option<&str>) -> Result<&str, JwtError> {
        let value: &str = header.ok_or(JwtError::MalformedAuthorization)?;
        let (scheme, token): (&str, &str) = value
            .split_once(' ')
            .ok_or(JwtError::MalformedAuthorization)?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            return Err(JwtError::MalformedAuthorization);
        }
        let token: &str = token.trim();
        if token.is_empty() {
            return Err(JwtError::MalformedAuthorization);
        }
        Ok(token)
    }

    /// Validate a raw token.
    ///
    /// `now_unix` is passed in rather than read from the clock so that a single
    /// request observes one time, and so tests are deterministic.
    pub fn validate(&self, token: &str, now_unix: i64) -> Result<Principal, JwtError> {
        // Read the header without trusting it. `jsonwebtoken`'s `decode_header`
        // only parses; no signature has been checked at this point.
        //
        // `alg: none` never reaches the pin below: `jsonwebtoken` models
        // `Algorithm` as a closed enum with no `None` variant, so a header naming
        // `none` fails to deserialize and is rejected as `Malformed`. That is a
        // rejection at the right moment (before any verification), and the
        // `Malformed` mapping still renders as 401. It is worth knowing which
        // layer stops it: if the library ever gained a `None` variant, this pin
        // would refuse it as an unexpected algorithm, so both layers are covered.
        let header: jsonwebtoken::Header =
            jsonwebtoken::decode_header(token).map_err(|_| JwtError::Malformed)?;

        // The pin. A token that asks for `none`, or for a different algorithm
        // than the one configured, is refused here — before any cryptographic
        // operation that could be confused by it.
        if header.alg != Self::to_jsonwebtoken_alg(self.algorithm) {
            return Err(JwtError::UnexpectedAlgorithm);
        }

        // Even after the header check, `Validation` is told the single permitted
        // algorithm, so a change in the check above cannot widen what verifies.
        let mut validation: Validation = Validation::new(Self::to_jsonwebtoken_alg(self.algorithm));
        validation.algorithms = vec![Self::to_jsonwebtoken_alg(self.algorithm)];

        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        validation.set_issuer(&[self.issuer.as_str()]);
        // Audience is checked explicitly after decoding. RFC 7519 lets `aud` be a
        // string or an array, and the library's own check reports an absent
        // audience as a *missing claim* rather than a mismatch. Turning it off
        // here gives every "this token is not for us" case one answer.
        validation.validate_aud = false;
        validation.leeway = self.leeway_secs;
        // `exp` and `nbf` are checked by `jsonwebtoken` against the system clock.
        // That is correct for production, but it would make the expiry tests
        // depend on the wall clock. To keep one code path, the library's own time
        // checks are disabled and re-implemented against `now_unix` right below.
        validation.validate_exp = false;
        validation.validate_nbf = false;

        let data: jsonwebtoken::TokenData<Claims> =
            jsonwebtoken::decode::<Claims>(token, &self.decoding_key, &validation)
                .map_err(Self::classify_decode_error)?;

        let claims: Claims = data.claims;

        // Time checks against the caller-supplied, single per-request `now`.
        let leeway: i64 = i64::try_from(self.leeway_secs).unwrap_or(0);
        let exp: i64 = claims.exp.ok_or(JwtError::MissingClaim)?;
        if now_unix > exp.saturating_add(leeway) {
            return Err(JwtError::Expired);
        }
        if let Some(nbf) = claims.nbf
            && now_unix < nbf.saturating_sub(leeway)
        {
            return Err(JwtError::NotYetValid);
        }

        // `iss` is enforced by `Validation`; `aud` is enforced here. Both have an
        // explicit check below so the reported error names the actual reason
        // rather than the library's coarse `InvalidIssuer`/`InvalidAudience`.
        // A token with no `aud` at all is `MissingClaim`; a token with an `aud`
        // naming someone else is `WrongAudience`. Both render as 401.
        let issuer: &str = claims.iss.as_deref().ok_or(JwtError::MissingClaim)?;
        if issuer != self.issuer {
            return Err(JwtError::WrongIssuer);
        }
        let audience: &Audience = claims.aud.as_ref().ok_or(JwtError::MissingClaim)?;
        if !audience.contains(&self.audience) {
            return Err(JwtError::WrongAudience);
        }

        if claims.sub.is_empty() {
            return Err(JwtError::MissingClaim);
        }

        Ok(Principal {
            subject: claims.sub,
        })
    }

    fn to_jsonwebtoken_alg(algorithm: JwtAlgorithm) -> Algorithm {
        match algorithm {
            JwtAlgorithm::Rs256 => Algorithm::RS256,
            JwtAlgorithm::Hs256 => Algorithm::HS256,
        }
    }

    /// Map the library's error to ours. `InvalidSignature` and every malformed
    /// case stay distinct internally; both render as `401` outside.
    fn classify_decode_error(error: jsonwebtoken::errors::Error) -> JwtError {
        use jsonwebtoken::errors::ErrorKind;
        match error.kind() {
            ErrorKind::InvalidSignature => JwtError::InvalidSignature,
            ErrorKind::ExpiredSignature => JwtError::Expired,
            ErrorKind::ImmatureSignature => JwtError::NotYetValid,
            ErrorKind::InvalidIssuer => JwtError::WrongIssuer,
            ErrorKind::InvalidAudience => JwtError::WrongAudience,
            ErrorKind::MissingRequiredClaim(_) => JwtError::MissingClaim,
            // `jsonwebtoken` reports a header/validation algorithm disagreement
            // as `InvalidAlgorithm`; it is the confusion attempt.
            ErrorKind::InvalidAlgorithm | ErrorKind::InvalidAlgorithmName => {
                JwtError::UnexpectedAlgorithm
            }
            _ => JwtError::Malformed,
        }
    }

    /// Validate through a [`Clock`]. The only production entry point.
    pub fn validate_with_clock(
        &self,
        token: &str,
        clock: &dyn Clock,
    ) -> Result<Principal, JwtError> {
        self.validate(token, clock.now_unix())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum JwtSetupError {
    #[error("the configured verification key could not be parsed: {0}")]
    InvalidKey(String),
    #[error("the configured algorithm and key form disagree")]
    AlgorithmKeyMismatch,
}
