//! The two TLS fronts: the certificate settings a process's public fronts parse from
//! env-shaped values (`TlsFronts`/`TlsFront`, `PemFiles`), and the HTTPS and client
//! certificate material boot resolves from them (`HttpsTls`, `resolve_https_tls`,
//! `resolve_client_tls`).

use std::sync::Arc;

use anyhow::Context as _;
use rustls::server::ResolvesServerCert;

use crate::normalize_mailto;

/// The certificate settings of a process's public fronts (HTTPS and client QUIC).
/// Every public front main (`cmd/server`, `cmd/gateway-svc`) reads the env, parses it
/// via [`TlsFronts::from_values`] and hands the result to [`crate::Config::with_tls`]; modules
/// see nothing. [`crate::run`] resolves the client plane's certificate source from it once at boot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TlsFronts {
    /// How the HTTP front terminates TLS; `None` = plain HTTP.
    pub https: Option<TlsFront>,
    /// The client QUIC front's own PEM cert chain + key (`CLIENT_TLS_CERT_PATH`,
    /// `CLIENT_TLS_KEY_PATH`), for a deployment whose HTTPS terminates elsewhere.
    /// `None` = the client front follows `https`.
    pub client_files: Option<PemFiles>,
}

/// A PEM certificate chain file (leaf first) and its private key file.
#[derive(Debug, Clone, PartialEq)]
pub struct PemFiles {
    pub cert: std::path::PathBuf,
    pub key: std::path::PathBuf,
}

impl TlsFronts {
    /// Parses both fronts from env-shaped values; unset and blank read the same.
    /// `TLS_MODE` and its keys select the HTTPS front (`off` | `files` | `acme`, see
    /// [`TlsFront`]); `CLIENT_TLS_CERT_PATH` and `CLIENT_TLS_KEY_PATH` are both set or
    /// both unset, one alone is an error naming the missing key.
    pub fn from_values(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<TlsFronts> {
        let https = TlsFront::from_values(&get)?;
        let non_blank = |key: &str| get(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let client_files = match (non_blank("CLIENT_TLS_CERT_PATH"), non_blank("CLIENT_TLS_KEY_PATH")) {
            (Some(cert), Some(key)) => Some(PemFiles {
                cert: std::path::PathBuf::from(cert),
                key: std::path::PathBuf::from(key),
            }),
            (None, None) => None,
            (Some(_), None) => anyhow::bail!(
                "CLIENT_TLS_CERT_PATH is set but CLIENT_TLS_KEY_PATH is not (set both or neither)"
            ),
            (None, Some(_)) => anyhow::bail!(
                "CLIENT_TLS_KEY_PATH is set but CLIENT_TLS_CERT_PATH is not (set both or neither)"
            ),
        };
        Ok(TlsFronts { https, client_files })
    }
}

/// How the HTTP front terminates TLS — the `https` half of [`TlsFronts`].
#[derive(Debug, Clone, PartialEq)]
pub enum TlsFront {
    /// Serve HTTPS from an operator-provided PEM cert chain + private key.
    Files {
        cert: std::path::PathBuf,
        key: std::path::PathBuf,
    },
    /// Serve HTTPS with certificates obtained/renewed automatically from Let's
    /// Encrypt via rustls-acme (TLS-ALPN-01 — no port-80 listener needed). Certs and
    /// the account key persist in `cache_dir` across restarts.
    Acme {
        /// Domains on the certificate (SANs) — TLS-ALPN-01 is answered inline on the
        /// HTTPS listener itself, so each must resolve to this host.
        domains: Vec<String>,
        /// Directory for the ACME account + issued-cert cache (created if absent).
        cache_dir: std::path::PathBuf,
        /// Optional operator contact (an email address; rendered as `mailto:`).
        contact: Option<String>,
    },
}

/// Default ACME account/cert cache directory, next to the repo's other `run/` state.
const DEFAULT_ACME_CACHE_DIR: &str = "run/acme-cache";

impl TlsFront {
    /// Parses the TLS front from env-shaped values; `Ok(None)` = plain HTTP. Unset and
    /// blank read the same, and partial config fails startup loudly:
    /// - `TLS_MODE` — `off` (default) | `files` | `acme`; anything else is an error,
    ///   never silently "off".
    /// - `files`: `TLS_CERT_PATH` + `TLS_KEY_PATH` both required (PEM paths).
    /// - `acme`: `ACME_DOMAINS` required (comma-separated, at least one non-blank),
    ///   `ACME_CONTACT` optional, `ACME_CACHE_DIR` optional (default `run/acme-cache`).
    fn from_values(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<TlsFront>> {
        let non_blank = |key: &str| get(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mode = non_blank("TLS_MODE").unwrap_or_else(|| "off".to_string());
        match mode.to_ascii_lowercase().as_str() {
            "off" => Ok(None),
            "files" => {
                let cert = non_blank("TLS_CERT_PATH")
                    .ok_or_else(|| anyhow::anyhow!("TLS_MODE=files requires TLS_CERT_PATH"))?;
                let key = non_blank("TLS_KEY_PATH")
                    .ok_or_else(|| anyhow::anyhow!("TLS_MODE=files requires TLS_KEY_PATH"))?;
                Ok(Some(TlsFront::Files {
                    cert: std::path::PathBuf::from(cert),
                    key: std::path::PathBuf::from(key),
                }))
            }
            "acme" => {
                let domains: Vec<String> = get("ACME_DOMAINS")
                    .as_deref()
                    .unwrap_or_default()
                    .split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string)
                    .collect();
                if domains.is_empty() {
                    anyhow::bail!(
                        "TLS_MODE=acme requires ACME_DOMAINS (comma-separated, at least one domain)"
                    );
                }
                let cache_dir = non_blank("ACME_CACHE_DIR")
                    .unwrap_or_else(|| DEFAULT_ACME_CACHE_DIR.to_string());
                Ok(Some(TlsFront::Acme {
                    domains,
                    cache_dir: std::path::PathBuf::from(cache_dir),
                    contact: non_blank("ACME_CONTACT"),
                }))
            }
            other => anyhow::bail!(
                "unknown TLS_MODE {other:?} — expected \"off\", \"files\" or \"acme\" \
                 (refusing to guess; unset means off)"
            ),
        }
    }
}

/// The HTTPS front's certificate, resolved at boot by [`resolve_https_tls`] and served
/// by [`crate::serve_https`].
pub(crate) enum HttpsTls {
    Files {
        config: axum_server::tls_rustls::RustlsConfig,
        cert: std::path::PathBuf,
    },
    /// The process's one ACME state: `acceptor` and the client front read its resolver,
    /// and `state` is driven by [`crate::serve_https`].
    Acme {
        acceptor: rustls_acme::axum::AxumAcceptor,
        state: rustls_acme::AcmeState<std::io::Error>,
        domains: Vec<String>,
        cache_dir: std::path::PathBuf,
    },
}

/// The HTTPS front and the certificate resolver the client front falls back to.
type HttpsTlsPair = (Option<HttpsTls>, Option<Arc<dyn ResolvesServerCert>>);

/// Resolves the HTTPS front, returning it with the certificate resolver the client
/// front falls back to. PEM files go through the same loader as the client front's,
/// with the ALPN list axum-server's own PEM loader sets (`h2`, `http/1.1`).
pub(crate) fn resolve_https_tls(
    front: Option<&TlsFront>,
) -> anyhow::Result<HttpsTlsPair> {
    match front {
        None => Ok((None, None)),
        Some(TlsFront::Files { cert, key }) => {
            let certs = edge::pem_cert_resolver(cert, key).context("https front certificate")?;
            let mut config = rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_cert_resolver(certs.clone());
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            let https = HttpsTls::Files {
                config: axum_server::tls_rustls::RustlsConfig::from_config(Arc::new(config)),
                cert: cert.clone(),
            };
            Ok((Some(https), Some(certs)))
        }
        Some(TlsFront::Acme {
            domains,
            cache_dir,
            contact,
        }) => {
            let state = rustls_acme::AcmeConfig::new(domains.clone())
                .contact(contact.iter().map(|c| normalize_mailto(c)))
                .cache(rustls_acme::caches::DirCache::new(cache_dir.clone()))
                .directory_lets_encrypt(true)
                .state();
            let acceptor = state.axum_acceptor(state.default_rustls_config());
            let certs: Arc<dyn ResolvesServerCert> = state.resolver();
            let https = HttpsTls::Acme {
                acceptor,
                state,
                domains: domains.clone(),
                cache_dir: cache_dir.clone(),
            };
            Ok((Some(https), Some(certs)))
        }
    }
}

/// Resolves the client QUIC front's certificate: its own PEM files, else the HTTPS
/// front's certificate (`https_certs`), else a dev CA leaf. A bad file is an error,
/// never a fallback.
pub(crate) fn resolve_client_tls(
    client_files: Option<&PemFiles>,
    https_certs: Option<Arc<dyn ResolvesServerCert>>,
) -> anyhow::Result<edge::ClientPlaneTlsConfig> {
    let certs = match (client_files, https_certs) {
        (Some(files), _) => {
            edge::pem_cert_resolver(&files.cert, &files.key).context("client front certificate")?
        }
        (None, Some(certs)) => certs,
        (None, None) => {
            tracing::warn!(
                "TLS_MODE=off and no CLIENT_TLS_CERT_PATH/CLIENT_TLS_KEY_PATH: the client QUIC \
                 front serves a dev certificate that only clients trusting the dev CA accept"
            );
            let ca = edge::shared_dev_ca().context("edge ca")?;
            return ca.server_tls_public().context("client edge tls");
        }
    };
    edge::ClientPlaneTlsConfig::new(certs).context("client edge tls")
}
