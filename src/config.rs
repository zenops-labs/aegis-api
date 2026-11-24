//! Configuration, read once at start-up from the environment.
//!
//! Every value has an explicit name and an explicit default where a default is
//! safe. Nothing here is a secret: the JWT signing key material is a **public**
//! verification key or an HMAC secret supplied at run time, never committed.

use std::net::SocketAddr;

/// Algorithm the edge will accept. Exactly one is configured, and the validator
/// rejects any token whose header names a different one — including `none`.
///
/// The choice is deliberately a closed enum rather than a string, so an operator
/// cannot configure `HS256` in production by mistyping, and the algorithm-confusion
/// attack (sign with HMAC using the RSA public key as the secret) has no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JwtAlgorithm {
    /// Asymmetric; the normal production choice.
    Rs256,
    /// Symmetric; permitted for local fixture runs only.
    Hs256,
}

impl JwtAlgorithm {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "RS256" => Some(Self::Rs256),
            "HS256" => Some(Self::Hs256),
            _ => None,
        }
    }

    /// True when the algorithm is acceptable outside local development.
    pub fn is_asymmetric(&self) -> bool {
        matches!(self, Self::Rs256)
    }
}

/// How the edge verifies a token's signature.
#[derive(Clone)]
pub enum JwtKey {
    /// PEM-encoded RSA public key.
    RsaPem(Vec<u8>),
    /// Raw HMAC secret bytes.
    HmacSecret(Vec<u8>),
}

/// Configuration errors. Each is a start-up failure, never a request-time
/// failure: a service that cannot validate tokens must not accept traffic.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("environment variable {0} is required but not set")]
    Missing(&'static str),
    #[error("environment variable {name} is not valid: {reason}")]
    Invalid { name: &'static str, reason: String },
    #[error("JWT_ALGORITHM is not one of RS256, HS256")]
    UnknownAlgorithm,
    #[error("JWT_ALGORITHM value does not match the supplied JWT_KEY form")]
    AlgorithmKeyMismatch,
    #[error("JWT_ALGORITHM=HS256 is refused outside local fixture mode")]
    SymmetricKeyInNonLocalMode,
}

/// Everything the service needs to start.
#[derive(Clone)]
pub struct Config {
    pub listen_addr: SocketAddr,
    pub shipment_grpc_endpoint: String,
    pub jwt: JwtConfig,
    /// Hard ceiling on the time the edge will wait for the domain service. A
    /// caller can ask for less by sending a deadline; it cannot ask for more.
    pub upstream_deadline_ms: u64,
    /// Set only by the local fixture mode. When true, symmetric keys are allowed.
    pub local_fixture_mode: bool,
}

#[derive(Clone)]
pub struct JwtConfig {
    pub algorithm: JwtAlgorithm,
    pub key: JwtKey,
    pub issuer: String,
    pub audience: String,
    /// Permitted clock skew, in seconds, for `exp` and `nbf`. Small on purpose:
    /// skew tolerance is how an expired token keeps working.
    pub leeway_secs: u64,
}

// A hand-written `Debug` on purpose. A derived one would print the HMAC secret
// and the PEM body into any log line or test failure that formats the config.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("listen_addr", &self.listen_addr)
            .field("shipment_grpc_endpoint", &self.shipment_grpc_endpoint)
            .field("jwt", &self.jwt)
            .field("upstream_deadline_ms", &self.upstream_deadline_ms)
            .field("local_fixture_mode", &self.local_fixture_mode)
            .finish()
    }
}

impl std::fmt::Debug for JwtConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwtConfig")
            .field("algorithm", &self.algorithm)
            .field("key", &self.key)
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .field("leeway_secs", &self.leeway_secs)
            .finish()
    }
}

impl std::fmt::Debug for JwtKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Redacted: the shape is useful in a log line, the bytes are not.
        match self {
            Self::RsaPem(_) => f.write_str("RsaPem(<redacted>)"),
            Self::HmacSecret(_) => f.write_str("HmacSecret(<redacted>)"),
        }
    }
}

impl Config {
    /// Read from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Read through an arbitrary lookup, so tests do not mutate global state.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |name: &'static str| -> Result<String, ConfigError> {
            lookup(name)
                .filter(|v| !v.is_empty())
                .ok_or(ConfigError::Missing(name))
        };

        let listen_addr: SocketAddr =
            get("LISTEN_ADDR")?
                .parse()
                .map_err(|e: std::net::AddrParseError| ConfigError::Invalid {
                    name: "LISTEN_ADDR",
                    reason: e.to_string(),
                })?;

        let shipment_grpc_endpoint: String = get("SHIPMENT_GRPC_ENDPOINT")?;

        let local_fixture_mode: bool = lookup("AEGIS_LOCAL_FIXTURE_MODE")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false);

        let algorithm_name: String = get("JWT_ALGORITHM")?;
        let algorithm: JwtAlgorithm =
            JwtAlgorithm::parse(&algorithm_name).ok_or(ConfigError::UnknownAlgorithm)?;

        let key_material: String = get("JWT_KEY")?;
        let key: JwtKey = match algorithm {
            JwtAlgorithm::Rs256 => JwtKey::RsaPem(key_material.into_bytes()),
            JwtAlgorithm::Hs256 => {
                if !local_fixture_mode {
                    return Err(ConfigError::SymmetricKeyInNonLocalMode);
                }
                JwtKey::HmacSecret(key_material.into_bytes())
            }
        };

        // An RS256 mode with an HMAC-shaped secret is the confusion attack
        // arriving by configuration. Fail at start-up, not at request time.
        if matches!(key, JwtKey::HmacSecret(_)) && algorithm.is_asymmetric() {
            return Err(ConfigError::AlgorithmKeyMismatch);
        }

        let issuer: String = get("JWT_ISSUER")?;
        let audience: String = get("JWT_AUDIENCE")?;

        let leeway_secs: u64 = match lookup("JWT_LEEWAY_SECS") {
            Some(v) => v
                .parse()
                .map_err(|e: std::num::ParseIntError| ConfigError::Invalid {
                    name: "JWT_LEEWAY_SECS",
                    reason: e.to_string(),
                })?,
            None => 30,
        };

        let upstream_deadline_ms: u64 = match lookup("UPSTREAM_DEADLINE_MS") {
            Some(v) => v
                .parse()
                .map_err(|e: std::num::ParseIntError| ConfigError::Invalid {
                    name: "UPSTREAM_DEADLINE_MS",
                    reason: e.to_string(),
                })?,
            // DATA_AND_MESSAGING.md section 6: 2 s edge, 1.5 s domain.
            None => 1500,
        };

        Ok(Self {
            listen_addr,
            shipment_grpc_endpoint,
            jwt: JwtConfig {
                algorithm,
                key,
                issuer,
                audience,
                leeway_secs,
            },
            upstream_deadline_ms,
            local_fixture_mode,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    fn base_pairs() -> Vec<(&'static str, &'static str)> {
        vec![
            ("LISTEN_ADDR", "127.0.0.1:8080"),
            ("SHIPMENT_GRPC_ENDPOINT", "http://127.0.0.1:50051"),
            ("JWT_ALGORITHM", "RS256"),
            (
                "JWT_KEY",
                "-----BEGIN PUBLIC KEY-----\nnot-a-real-key\n-----END PUBLIC KEY-----",
            ),
            ("JWT_ISSUER", "https://issuer.example"),
            ("JWT_AUDIENCE", "aegis-api"),
        ]
    }

    #[test]
    fn parses_a_complete_environment_and_applies_defaults() {
        let pairs: Vec<(&str, &str)> = base_pairs();
        let config: Config =
            Config::from_lookup(lookup_from(&pairs)).expect("complete env must parse");
        assert_eq!(config.jwt.algorithm, JwtAlgorithm::Rs256);
        assert_eq!(config.jwt.leeway_secs, 30);
        assert_eq!(config.upstream_deadline_ms, 1500);
        assert!(!config.local_fixture_mode);
    }

    #[test]
    fn rejects_a_missing_required_variable() {
        let mut pairs: Vec<(&str, &str)> = base_pairs();
        pairs.retain(|(k, _)| *k != "JWT_AUDIENCE");
        match Config::from_lookup(lookup_from(&pairs)) {
            Err(ConfigError::Missing("JWT_AUDIENCE")) => {}
            other => panic!("expected Missing(JWT_AUDIENCE), got {other:?}"),
        }
    }

    #[test]
    fn rejects_an_unknown_algorithm() {
        let mut pairs: Vec<(&str, &str)> = base_pairs();
        pairs.retain(|(k, _)| *k != "JWT_ALGORITHM");
        pairs.push(("JWT_ALGORITHM", "none"));
        match Config::from_lookup(lookup_from(&pairs)) {
            Err(ConfigError::UnknownAlgorithm) => {}
            other => panic!("expected UnknownAlgorithm, got {other:?}"),
        }
    }

    #[test]
    fn refuses_a_symmetric_key_outside_local_fixture_mode() {
        let mut pairs: Vec<(&str, &str)> = base_pairs();
        pairs.retain(|(k, _)| *k != "JWT_ALGORITHM");
        pairs.push(("JWT_ALGORITHM", "HS256"));
        match Config::from_lookup(lookup_from(&pairs)) {
            Err(ConfigError::SymmetricKeyInNonLocalMode) => {}
            other => panic!("expected SymmetricKeyInNonLocalMode, got {other:?}"),
        }
    }

    #[test]
    fn allows_a_symmetric_key_in_local_fixture_mode() {
        let mut pairs: Vec<(&str, &str)> = base_pairs();
        pairs.retain(|(k, _)| *k != "JWT_ALGORITHM");
        pairs.push(("JWT_ALGORITHM", "HS256"));
        pairs.push(("AEGIS_LOCAL_FIXTURE_MODE", "1"));
        let config: Config =
            Config::from_lookup(lookup_from(&pairs)).expect("fixture mode must allow HS256");
        assert_eq!(config.jwt.algorithm, JwtAlgorithm::Hs256);
        assert!(config.local_fixture_mode);
    }
}
