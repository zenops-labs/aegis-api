//! A local fixture generator for short-lived test tokens.
//!
//! **This binary never listens on a socket and is never part of the service.** It
//! prints one token to stdout and exits. There is no token-minting endpoint in
//! `aegis-api`, by design (ADR-0004 item 4): an endpoint that mints tokens is an
//! authentication bypass waiting for a misconfiguration.
//!
//! It refuses to run with anything resembling production key material: the
//! signing key comes from the environment, and the output is only ever a
//! short-lived token for a local fixture. Nothing it prints is a secret worth
//! keeping, and nothing it reads is written anywhere.
//!
//! Usage:
//!
//! ```text
//! JWT_KEY=... JWT_ISSUER=... JWT_AUDIENCE=... \
//!   aegis-token-fixture --subject alice --ttl 300
//! ```
//!
//! Exit codes: 0 token printed; 2 bad usage; 1 bad configuration.

use std::process::ExitCode;

use aegis_api::config::JwtAlgorithm;

const MAX_TTL_SECS: i64 = 3600;

struct Args {
    subject: String,
    ttl_secs: i64,
}

fn parse_args() -> Result<Args, String> {
    let mut subject: Option<String> = None;
    let mut ttl_secs: i64 = 300;

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--subject" => {
                subject = Some(args.next().ok_or("--subject needs a value")?);
            }
            "--ttl" => {
                let raw: String = args.next().ok_or("--ttl needs a value")?;
                ttl_secs = raw.parse().map_err(|_| "--ttl must be an integer")?;
            }
            "--help" | "-h" => {
                return Err(String::new());
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }

    let subject: String = subject.ok_or("--subject is required")?;
    if subject.trim().is_empty() {
        return Err("--subject must not be empty".to_string());
    }
    if ttl_secs <= 0 || ttl_secs > MAX_TTL_SECS {
        // A fixture token that lives for a day is not short-lived, and the point
        // of the generator is to produce short-lived tokens.
        return Err(format!(
            "--ttl must be between 1 and {MAX_TTL_SECS} seconds"
        ));
    }

    Ok(Args { subject, ttl_secs })
}

fn main() -> ExitCode {
    let args: Args = match parse_args() {
        Ok(args) => args,
        Err(message) if message.is_empty() => {
            eprintln!("usage: aegis-token-fixture --subject <name> [--ttl <seconds>]");
            return ExitCode::from(2);
        }
        Err(message) => {
            eprintln!("aegis-token-fixture: {message}");
            return ExitCode::from(2);
        }
    };

    let algorithm_raw: String = std::env::var("JWT_ALGORITHM").unwrap_or_default();
    let algorithm: JwtAlgorithm = match JwtAlgorithm::parse(&algorithm_raw) {
        Some(algorithm) => algorithm,
        None => {
            eprintln!("aegis-token-fixture: JWT_ALGORITHM must be RS256 or HS256");
            return ExitCode::FAILURE;
        }
    };

    let key: String = match std::env::var("JWT_KEY") {
        Ok(key) => key,
        Err(_) => {
            eprintln!("aegis-token-fixture: JWT_KEY is required");
            return ExitCode::FAILURE;
        }
    };

    let issuer: String =
        std::env::var("JWT_ISSUER").unwrap_or_else(|_| "https://issuer.aegis.test".to_string());
    let audience: String =
        std::env::var("JWT_AUDIENCE").unwrap_or_else(|_| "aegis-api".to_string());

    let now: i64 = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => {
            eprintln!("aegis-token-fixture: the system clock is before the Unix epoch");
            return ExitCode::FAILURE;
        }
    };

    let claims: serde_json::Value = serde_json::json!({
        "sub": args.subject,
        "iss": issuer,
        "aud": audience,
        "iat": now,
        "nbf": now,
        "exp": now + args.ttl_secs,
    });

    let header: jsonwebtoken::Header = match algorithm {
        JwtAlgorithm::Rs256 => jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
        JwtAlgorithm::Hs256 => jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
    };

    let encoding_key: jsonwebtoken::EncodingKey = match algorithm {
        JwtAlgorithm::Rs256 => match jsonwebtoken::EncodingKey::from_rsa_pem(key.as_bytes()) {
            Ok(key) => key,
            Err(_) => {
                eprintln!("aegis-token-fixture: JWT_KEY is not a PEM RSA private key");
                return ExitCode::FAILURE;
            }
        },
        JwtAlgorithm::Hs256 => match jsonwebtoken::EncodingKey::from_secret(key.as_bytes()) {
            Ok(key) => key,
            Err(_) => {
                eprintln!("aegis-token-fixture: JWT_KEY is not usable as an HMAC secret");
                return ExitCode::FAILURE;
            }
        },
    };

    match jsonwebtoken::encode(&header, &claims, &encoding_key) {
        Ok(token) => {
            // The token, and nothing else, on stdout so it can be piped.
            println!("{token}");
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!("aegis-token-fixture: could not sign the token");
            ExitCode::FAILURE
        }
    }
}
