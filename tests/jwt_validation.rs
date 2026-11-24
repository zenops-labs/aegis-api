//! Deterministic unit tests for JWT validation.
//!
//! The time-sensitive cases drive a [`ManualClock`] rather than sleeping, so they
//! cannot pass by accident on a fast machine or fail on a slow one. The keys are
//! generated once per test process from a fixed source; they are test material
//! and nothing else.

use aegis_api::clock::ManualClock;
use aegis_api::config::{JwtAlgorithm, JwtConfig, JwtKey};
use aegis_api::jwt::{Audience, Claims, JwtError, JwtValidator};

const ISSUER: &str = "https://issuer.aegis.test";
const AUDIENCE: &str = "aegis-api";
const NOW: i64 = 1_800_000_000;

/// A valid HMAC secret of adequate length for HS256.
const HMAC_SECRET: &[u8] = b"aegis-test-only-hmac-secret-not-used-anywhere-real-0123456789";

fn hmac_config() -> JwtConfig {
    JwtConfig {
        algorithm: JwtAlgorithm::Hs256,
        key: JwtKey::HmacSecret(HMAC_SECRET.to_vec()),
        issuer: ISSUER.to_string(),
        audience: AUDIENCE.to_string(),
        leeway_secs: 0,
    }
}

fn hmac_validator() -> JwtValidator {
    JwtValidator::new(&hmac_config()).expect("test validator must build")
}

fn claims(sub: &str) -> Claims {
    Claims {
        sub: sub.to_string(),
        iss: Some(ISSUER.to_string()),
        aud: Some(Audience::One(AUDIENCE.to_string())),
        exp: Some(NOW + 300),
        nbf: Some(NOW - 300),
    }
}

/// Sign with the given secret and the given algorithm, as a token issuer would.
fn sign_with(claims: &Claims, secret: &[u8], alg: jsonwebtoken::Algorithm) -> String {
    let header: jsonwebtoken::Header = jsonwebtoken::Header::new(alg);
    let key: jsonwebtoken::EncodingKey =
        jsonwebtoken::EncodingKey::from_secret(secret).expect("hmac encoding key");
    jsonwebtoken::encode(&header, claims, &key).expect("signing a test token must succeed")
}

fn sign_valid(claims: &Claims) -> String {
    sign_with(claims, HMAC_SECRET, jsonwebtoken::Algorithm::HS256)
}

// ----------------------------------------------------------------- happy path

#[test]
fn accepts_a_valid_token() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims("alice"));
    let principal = validator
        .validate(&token, NOW)
        .expect("valid token must be accepted");
    assert_eq!(principal.subject, "alice");
}

#[test]
fn accepts_an_audience_array_containing_the_expected_value() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.aud = Some(Audience::Many(vec![
        "other-api".to_string(),
        AUDIENCE.to_string(),
    ]));
    let token: String = sign_valid(&c);
    validator
        .validate(&token, NOW)
        .expect("audience array containing ours must be accepted");
}

#[test]
fn accepts_a_token_within_the_leeway_just_after_expiry() {
    let mut config: JwtConfig = hmac_config();
    config.leeway_secs = 30;
    let validator: JwtValidator = JwtValidator::new(&config).expect("build");
    let token: String = sign_valid(&claims("alice"));
    validator
        .validate(&token, NOW + 300 + 29)
        .expect("29 s past exp with 30 s leeway must be accepted");
}

// ------------------------------------------------------------- negative cases

#[test]
fn rejects_an_expired_token() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims("alice"));
    assert_eq!(
        validator.validate(&token, NOW + 301),
        Err(JwtError::Expired),
        "a token 1 s past exp with zero leeway must be refused"
    );
}

#[test]
fn rejects_a_token_not_yet_valid() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.nbf = Some(NOW + 60);
    let token: String = sign_valid(&c);
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::NotYetValid));
}

#[test]
fn rejects_a_token_with_no_exp() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.exp = None;
    let token: String = sign_valid(&c);
    // A token that never expires is not short-lived, so it is not acceptable.
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::MissingClaim));
}

#[test]
fn rejects_the_wrong_audience() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.aud = Some(Audience::One("some-other-service".to_string()));
    let token: String = sign_valid(&c);
    assert_eq!(
        validator.validate(&token, NOW),
        Err(JwtError::WrongAudience)
    );
}

#[test]
fn rejects_the_wrong_issuer() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.iss = Some("https://evil.example".to_string());
    let token: String = sign_valid(&c);
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::WrongIssuer));
}

#[test]
fn rejects_a_missing_audience() {
    let validator: JwtValidator = hmac_validator();
    let mut c: Claims = claims("alice");
    c.aud = None;
    let token: String = sign_valid(&c);
    // Absent, not mismatched: there is no audience claim to disagree with, so
    // the token is refused as missing a required claim. Either way: 401.
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::MissingClaim));
}

/// The `alg: none` attack: an unsigned token claiming `none`.
///
/// Built by hand, because a well-behaved library will not mint one. The third
/// segment is empty, which is what the attack looks like on the wire.
///
/// The expected error is `Malformed`, not `UnexpectedAlgorithm`, and the reason
/// matters: `jsonwebtoken`'s `Algorithm` enum has no `None` variant, so a header
/// naming `none` cannot deserialize and is refused while the header is parsed —
/// before any signature work and before our pin is even consulted. The token is
/// still rejected, which is the property under test; the assertion names the
/// actual mechanism rather than a desired one, so a change in the library that
/// let `none` through would surface here as a failing test.
#[test]
fn rejects_alg_none() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header: String = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload: String =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims("alice")).expect("serialise claims"));
    let token: String = format!("{header}.{payload}.");

    let validator: JwtValidator = hmac_validator();
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::Malformed));
}

#[test]
fn rejects_alg_none_with_a_junk_signature() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header: String = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let payload: String =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims("alice")).expect("serialise claims"));
    let token: String = format!("{header}.{payload}.c2ln");

    let validator: JwtValidator = hmac_validator();
    // Same mechanism as above: a non-empty signature does not change the fact
    // that the `none` header cannot be parsed into a known algorithm.
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::Malformed));
}

#[test]
fn rejects_a_tampered_signature() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims("alice"));

    // Flip one character of the signature segment. Any change must fail.
    let (body, signature): (&str, &str) = token.rsplit_once('.').expect("three segments");
    let mut tampered_sig: String = signature.to_string();
    let first: char = tampered_sig.chars().next().expect("non-empty signature");
    let replacement: char = if first == 'A' { 'B' } else { 'A' };
    tampered_sig.replace_range(0..first.len_utf8(), &replacement.to_string());
    let tampered: String = format!("{body}.{tampered_sig}");

    assert_eq!(
        validator.validate(&tampered, NOW),
        Err(JwtError::InvalidSignature)
    );
}

#[test]
fn rejects_a_token_signed_with_a_different_secret() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_with(
        &claims("alice"),
        b"a-completely-different-secret-0123456789abcdef",
        jsonwebtoken::Algorithm::HS256,
    );
    assert_eq!(
        validator.validate(&token, NOW),
        Err(JwtError::InvalidSignature)
    );
}

/// A payload edited after signing: the claims say `admin`, the signature is the
/// original one. Validation must fail on the signature, not on the claim.
#[test]
fn rejects_a_tampered_payload() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims("alice"));
    let mut parts = token.split('.');
    let header: &str = parts.next().expect("header");
    let _payload: &str = parts.next().expect("payload");
    let signature: &str = parts.next().expect("signature");

    let forged_payload: String =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims("root")).expect("serialise"));
    let forged: String = format!("{header}.{forged_payload}.{signature}");
    assert_eq!(
        validator.validate(&forged, NOW),
        Err(JwtError::InvalidSignature)
    );
}

/// Algorithm confusion, the real attack: we are configured for RS256, and the
/// attacker signs with HS256 using the RSA *public* key as the HMAC secret.
/// A validator that trusts the token header accepts this.
#[test]
fn rejects_algorithm_confusion_from_hs256_against_an_rs256_configuration() {
    let validator: JwtValidator = rs256_validator();

    let confusion_token: String = sign_with(
        &claims("attacker"),
        test_rsa_public_pem().as_bytes(),
        jsonwebtoken::Algorithm::HS256,
    );

    assert_eq!(
        validator.validate(&confusion_token, NOW),
        Err(JwtError::UnexpectedAlgorithm),
        "an HS256 token marketed to an RS256 validator must be refused by the pin"
    );
}

#[test]
fn rejects_malformed_authorization_headers() {
    assert_eq!(
        JwtValidator::bearer_from_header(None),
        Err(JwtError::MalformedAuthorization)
    );
    assert_eq!(
        JwtValidator::bearer_from_header(Some("Basic abc")),
        Err(JwtError::MalformedAuthorization)
    );
    assert_eq!(
        JwtValidator::bearer_from_header(Some("Bearer")),
        Err(JwtError::MalformedAuthorization)
    );
    assert_eq!(
        JwtValidator::bearer_from_header(Some("Bearer    ")),
        Err(JwtError::MalformedAuthorization)
    );
}

#[test]
fn accepts_a_case_insensitive_bearer_scheme() {
    let token: &str = JwtValidator::bearer_from_header(Some("bearer abc.def.ghi"))
        .expect("lower case scheme is valid per RFC 7235");
    assert_eq!(token, "abc.def.ghi");
}

#[test]
fn rejects_a_structurally_broken_token() {
    let validator: JwtValidator = hmac_validator();
    assert_eq!(
        validator.validate("not-a-jwt", NOW),
        Err(JwtError::Malformed)
    );
    assert_eq!(validator.validate("a.b", NOW), Err(JwtError::Malformed));
    assert_eq!(validator.validate("", NOW), Err(JwtError::Malformed));
}

#[test]
fn rejects_a_token_with_an_empty_subject() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims(""));
    assert_eq!(validator.validate(&token, NOW), Err(JwtError::MissingClaim));
}

// ------------------------------------------------------ clock integration

#[test]
fn validate_with_clock_uses_the_supplied_time() {
    let validator: JwtValidator = hmac_validator();
    let token: String = sign_valid(&claims("alice"));

    let clock: ManualClock = ManualClock::new(NOW);
    validator
        .validate_with_clock(&token, &clock)
        .expect("valid at NOW");

    clock.advance_secs(301);
    assert_eq!(
        validator.validate_with_clock(&token, &clock),
        Err(JwtError::Expired)
    );
}

// ------------------------------------------------------------------ RSA keys

/// Fixed primes for a 2048-bit RSA test key, generated once and recorded here.
///
/// Embedding the primes rather than generating them at test time removes any RNG
/// from the test suite: the RSA cases are then as deterministic as the HMAC ones,
/// and there is no committed private-key file for a secret scanner to flag. The
/// material is a throwaway modulus matching nothing; the tests assert only
/// accept and reject, never a signature byte.
const TEST_RSA_P: &str = "b47b790dbfc141b650370416a887da5acd0fb77aa3dedd59bc7d5e94b0a9def2a40e850fe6e51b081aa4b20f81eb5b2d801fe232ad863b4b49f57bc45d1aa6b0ad20d112a8b6d98e29fa5539f79add09fe4224664b0e3b6c2f30d7e8344a625da112bb4e9edf99b97d24175619abe9065cb05bff9793b942094c81f02236ec3f";
const TEST_RSA_Q: &str = "d919e848d4a053a6f3dfec196398008574f386805571692702a3357709fbdb28684d662306b4675d4547d3b4eb908db985e5c641f37b2bb73a7b2b5130c9b304f0f6c7004f0531c0e4fbcde58aef92e5e90cf0051383e6c19412f44fb15d3e385256945d1d945cdc8615952d12aa328f96f7e14a1a1d5e1352939ba20afcbf4f";

/// Decode a hex string into the big-integer type `rsa` 0.10 uses for key parts.
fn hex_to_uint(hex: &str) -> rsa::BoxedUint {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex pair"))
        .collect();
    let bits: u32 = u32::try_from(bytes.len() * 8).expect("fits in u32");
    rsa::BoxedUint::from_be_slice(&bytes, bits).expect("valid big integer")
}

fn test_rsa_private_key() -> rsa::PrivateKey {
    // `from_p_q` derives n, d and the CRT values, which avoids any hand-rolled
    // big-integer arithmetic in the test.
    rsa::PrivateKey::from_p_q(
        hex_to_uint(TEST_RSA_P),
        hex_to_uint(TEST_RSA_Q),
        rsa::BoxedUint::from(65537u64),
    )
    .expect("the fixed primes form a valid RSA key")
}

fn test_rsa_public_pem() -> String {
    use rsa::pkcs8::EncodePublicKey;
    test_rsa_private_key()
        .to_public_key()
        .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encoding the public key must succeed")
}

fn rs256_validator() -> JwtValidator {
    let config: JwtConfig = JwtConfig {
        algorithm: JwtAlgorithm::Rs256,
        key: JwtKey::RsaPem(test_rsa_public_pem().into_bytes()),
        issuer: ISSUER.to_string(),
        audience: AUDIENCE.to_string(),
        leeway_secs: 0,
    };
    JwtValidator::new(&config).expect("RS256 validator must build from the fixed key")
}

#[test]
fn accepts_a_validly_signed_rs256_token() {
    use rsa::pkcs8::{EncodePrivateKey, LineEnding};
    let private_pem: Vec<u8> = test_rsa_private_key()
        .to_pkcs8_pem(LineEnding::LF)
        .expect("encoding the private key must succeed")
        .as_bytes()
        .to_vec();

    let encoding_key: jsonwebtoken::EncodingKey =
        jsonwebtoken::EncodingKey::from_rsa_pem(&private_pem).expect("rsa encoding key");
    let header: jsonwebtoken::Header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    let token: String =
        jsonwebtoken::encode(&header, &claims("bob"), &encoding_key).expect("signing must succeed");

    let validator: JwtValidator = rs256_validator();
    let principal = validator
        .validate(&token, NOW)
        .expect("RS256 token must validate");
    assert_eq!(principal.subject, "bob");
}
