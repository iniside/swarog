//! The event bridge's configuration, read at `init`: loreserver's gRPC URL and what the bridge
//! trusts there, and the confidential client whose service token it calls with.
//!
//! `LORE_GRPC_URL`, `LOREHUB_BRIDGE_CLIENT_ID` and `LOREHUB_BRIDGE_CLIENT_SECRET` are set together or not
//! at all; none set is no bridge. Set, they need `LORE_AUDIENCE`, the audience the service token is
//! minted for. `LORE_GRPC_CA_FILE` (`https` only) is the one CA the bridge trusts, with no system
//! fallback; unset, an `https` URL is verified against the OS trust store. `LOREHUB_BRIDGE_SWEEP_SECS`
//! is the sweep period. Each variable's own value is checked before the combination, and any
//! failure fails startup.
//!
//! `LORE_HTTP_URL`, loreserver's HTTP listener, is the health check's target and needs no bridge;
//! an `https` one trusts what the bridge trusts.

use std::ffi::OsString;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use accountsapi::{ServiceTokens, MAX_CLIENT_ID_BYTES, MAX_CLIENT_SECRET_BYTES};
use authzapi::ResourceServer;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::RootCertStore;
use tonic::codegen::http::Uri;

use crate::catalog::AUDIENCE_VAR;
use crate::token::TokenCache;

pub(crate) const GRPC_URL_VAR: &str = "LORE_GRPC_URL";
pub(crate) const CLIENT_ID_VAR: &str = "LOREHUB_BRIDGE_CLIENT_ID";
pub(crate) const CLIENT_SECRET_VAR: &str = "LOREHUB_BRIDGE_CLIENT_SECRET";
pub(crate) const CA_FILE_VAR: &str = "LORE_GRPC_CA_FILE";
pub(crate) const SWEEP_SECS_VAR: &str = "LOREHUB_BRIDGE_SWEEP_SECS";
pub(crate) const HTTP_URL_VAR: &str = "LORE_HTTP_URL";

pub(crate) const DEFAULT_SWEEP: Duration = Duration::from_secs(60);
pub(crate) const MAX_SWEEP_SECS: u64 = 86_400;

/// A string whose `Debug` never shows it: the client secret and the service token.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn new(value: String) -> Secret {
        Secret(value)
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// The bridge as configured.
#[derive(Clone, Debug)]
pub(crate) struct BridgeConfig {
    /// loreserver's gRPC listener, scheme `http` or `https`, with its port.
    pub(crate) url: Uri,
    /// Set exactly when `url` is `https`.
    pub(crate) tls: Option<Tls>,
    pub(crate) client_id: String,
    pub(crate) client_secret: Secret,
    /// lorehub's `LORE_AUDIENCE`, the audience the service token is minted for.
    pub(crate) audience: String,
    pub(crate) sweep: Duration,
}

/// The TLS of an `https` URL: what the bridge trusts and the name the certificate must carry.
#[derive(Clone)]
pub(crate) struct Tls {
    pub(crate) config: Arc<rustls::ClientConfig>,
    pub(crate) server_name: ServerName<'static>,
    /// Whether `config` trusts the certificates of `LORE_GRPC_CA_FILE` alone.
    pub(crate) own_ca: bool,
}

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tls")
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

/// The configured bridge: its config and the token cache its calls take their bearer from.
pub(crate) struct Bridge {
    pub(crate) config: BridgeConfig,
    pub(crate) tokens: Arc<TokenCache>,
}

impl Bridge {
    pub(crate) fn new(config: BridgeConfig, mint: Arc<dyn ServiceTokens>) -> Bridge {
        let tokens = Arc::new(TokenCache::new(mint, &config));
        Bridge { config, tokens }
    }
}

/// loreserver's HTTP listener as configured, the target of the health check.
#[derive(Clone, Debug)]
pub(crate) struct HealthTarget {
    /// Scheme `http` or `https`, with its port.
    pub(crate) url: Uri,
    /// Set exactly when `url` is `https`; ALPN `http/1.1`.
    pub(crate) tls: Option<Tls>,
}

/// What an `https` URL is verified against.
enum Trust {
    /// Exactly the certificates of `LORE_GRPC_CA_FILE`.
    Anchor(RootCertStore),
    /// The OS's own verifier and trust store.
    System,
}

/// The verifier `Trust::System` gets for the TLS provider: the OS's ([`platform_trust`]) outside
/// tests. `Trust::Anchor` never asks for it.
pub(crate) type SystemTrust = dyn Fn(Arc<CryptoProvider>) -> anyhow::Result<Arc<dyn ServerCertVerifier>>;

/// The OS's own verifier and trust store.
fn platform_trust(provider: Arc<CryptoProvider>) -> anyhow::Result<Arc<dyn ServerCertVerifier>> {
    Ok(Arc::new(rustls_platform_verifier::Verifier::new(provider)?))
}

/// The bridge config from `env`, or `None` when none of its variables is set. `server` is lorehub's
/// resource server, whose audience the service token is minted for.
pub(crate) fn config(
    env: &dyn Fn(&str) -> Option<OsString>,
    server: Option<&ResourceServer>,
) -> anyhow::Result<Option<BridgeConfig>> {
    config_trusting(env, server, &platform_trust)
}

/// `LORE_HTTP_URL`, or `None` when it is unset. An `https` URL is verified against
/// `LORE_GRPC_CA_FILE` when set (set without the bridge, [`config`] already failed startup), else
/// against the OS trust store.
pub(crate) fn health_target(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<HealthTarget>> {
    health_target_trusting(env, &platform_trust)
}

/// [`health_target`] with `system` as the trust store of an `https` URL without `LORE_GRPC_CA_FILE`.
pub(crate) fn health_target_trusting(
    env: &dyn Fn(&str) -> Option<OsString>,
    system: &SystemTrust,
) -> anyhow::Result<Option<HealthTarget>> {
    let Some(raw) = var(env, HTTP_URL_VAR)? else {
        return Ok(None);
    };
    let url = parse_url(HTTP_URL_VAR, &raw)?;
    let tls = if url.scheme_str() == Some("https") {
        let trust = match var(env, CA_FILE_VAR)? {
            Some(path) => Trust::Anchor(read_ca(&path)?),
            None => Trust::System,
        };
        Some(tls(HTTP_URL_VAR, &url, trust, system, b"http/1.1")?)
    } else {
        None
    };
    Ok(Some(HealthTarget { url, tls }))
}

/// [`config`] with `system` as the trust store of an `https` URL without `LORE_GRPC_CA_FILE`.
pub(crate) fn config_trusting(
    env: &dyn Fn(&str) -> Option<OsString>,
    server: Option<&ResourceServer>,
    system: &SystemTrust,
) -> anyhow::Result<Option<BridgeConfig>> {
    let url = var(env, GRPC_URL_VAR)?
        .map(|raw| parse_url(GRPC_URL_VAR, &raw))
        .transpose()?;
    let client_id = var(env, CLIENT_ID_VAR)?.map(parse_client_id).transpose()?;
    let client_secret = var(env, CLIENT_SECRET_VAR)?.map(parse_client_secret).transpose()?;
    let anchor = var(env, CA_FILE_VAR)?.map(|path| read_ca(&path)).transpose()?;
    let sweep = var(env, SWEEP_SECS_VAR)?.map(|raw| parse_sweep(&raw)).transpose()?;

    let trio = [
        (GRPC_URL_VAR, url.is_some()),
        (CLIENT_ID_VAR, client_id.is_some()),
        (CLIENT_SECRET_VAR, client_secret.is_some()),
    ];
    let Some((first_set, _)) = trio.iter().find(|(_, set)| *set) else {
        for (name, set) in [(CA_FILE_VAR, anchor.is_some()), (SWEEP_SECS_VAR, sweep.is_some())] {
            if set {
                anyhow::bail!(
                    "{name} is set but the lorehub bridge is not: it needs {GRPC_URL_VAR}, {CLIENT_ID_VAR} and {CLIENT_SECRET_VAR}"
                );
            }
        }
        return Ok(None);
    };
    let Some(server) = server else {
        anyhow::bail!(
            "{first_set} is set but {AUDIENCE_VAR} is not: the lorehub bridge's service token is minted for lore's audience"
        );
    };
    let missing: Vec<&str> = trio.iter().filter(|(_, set)| !*set).map(|(name, _)| *name).collect();
    let (Some(url), Some(client_id), Some(client_secret)) = (url, client_id, client_secret) else {
        anyhow::bail!(
            "{GRPC_URL_VAR}, {CLIENT_ID_VAR} and {CLIENT_SECRET_VAR} are set together or not at all: {} not set",
            missing.join(" and ")
        );
    };
    let tls = if url.scheme_str() == Some("https") {
        Some(tls(
            GRPC_URL_VAR,
            &url,
            anchor.map_or(Trust::System, Trust::Anchor),
            system,
            b"h2",
        )?)
    } else {
        if anchor.is_some() {
            anyhow::bail!("{CA_FILE_VAR} is set but {GRPC_URL_VAR} is http://, which uses no TLS");
        }
        tracing::warn!(
            url = %url,
            "lorehub: the bridge dials loreserver over plain http, so its service token crosses the network in clear"
        );
        None
    };
    Ok(Some(BridgeConfig {
        url,
        tls,
        client_id,
        client_secret,
        audience: server.audience.clone(),
        sweep: sweep.unwrap_or(DEFAULT_SWEEP),
    }))
}

fn var(env: &dyn Fn(&str) -> Option<OsString>, name: &str) -> anyhow::Result<Option<String>> {
    env(name)
        .map(|raw| {
            raw.into_string()
                .map_err(|_| anyhow::anyhow!("invalid {name}: value is not valid UTF-8"))
        })
        .transpose()
}

/// The value of `name`, an `http` or `https` URL with a host and no path, query or credentials;
/// the port defaults to the scheme's.
fn parse_url(name: &str, raw: &str) -> anyhow::Result<Uri> {
    let uri: Uri = raw.parse().map_err(|e| anyhow::anyhow!("invalid {name}: {e}"))?;
    let default_port = match uri.scheme_str() {
        Some("http") => 80,
        Some("https") => 443,
        _ => anyhow::bail!("invalid {name}: the scheme must be http or https"),
    };
    let Some(authority) = uri.authority() else {
        anyhow::bail!("invalid {name}: no host");
    };
    if authority.as_str().contains('@') {
        anyhow::bail!("invalid {name}: credentials in the URL are not allowed");
    }
    if uri.path_and_query().is_some_and(|p| p.as_str() != "/") {
        anyhow::bail!("invalid {name}: a path or query is not allowed");
    }
    let port = authority.port_u16().unwrap_or(default_port);
    let scheme = uri.scheme_str().unwrap_or_default();
    format!("{scheme}://{}:{port}", authority.host())
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid {name}: {e}"))
}

fn parse_client_id(raw: String) -> anyhow::Result<String> {
    if raw.trim().is_empty() {
        anyhow::bail!("invalid {CLIENT_ID_VAR}: blank");
    }
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        anyhow::bail!("invalid {CLIENT_ID_VAR}: surrounding whitespace or a control character");
    }
    if raw.len() > MAX_CLIENT_ID_BYTES {
        anyhow::bail!("invalid {CLIENT_ID_VAR}: over {MAX_CLIENT_ID_BYTES} bytes");
    }
    Ok(raw)
}

fn parse_client_secret(raw: String) -> anyhow::Result<Secret> {
    if raw.trim().is_empty() {
        anyhow::bail!("invalid {CLIENT_SECRET_VAR}: blank");
    }
    if raw.trim() != raw || raw.chars().any(char::is_control) {
        anyhow::bail!("invalid {CLIENT_SECRET_VAR}: surrounding whitespace or a control character");
    }
    if raw.len() > MAX_CLIENT_SECRET_BYTES {
        anyhow::bail!("invalid {CLIENT_SECRET_VAR}: over {MAX_CLIENT_SECRET_BYTES} bytes");
    }
    Ok(Secret(raw))
}

/// A root store holding exactly the PEM certificates of `path`.
fn read_ca(path: &str) -> anyhow::Result<RootCertStore> {
    if path.trim().is_empty() {
        anyhow::bail!("invalid {CA_FILE_VAR}: blank");
    }
    let pem = std::fs::read(path).map_err(|e| anyhow::anyhow!("invalid {CA_FILE_VAR}: cannot read {path}: {e}"))?;
    let certs = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("invalid {CA_FILE_VAR}: {path} is not PEM: {e}"))?;
    if certs.is_empty() {
        anyhow::bail!("invalid {CA_FILE_VAR}: {path} holds no PEM certificate");
    }
    let mut roots = RootCertStore::empty();
    for cert in certs {
        roots.add(cert).map_err(|e| {
            anyhow::anyhow!("invalid {CA_FILE_VAR}: {path} holds a certificate that is no trust anchor: {e}")
        })?;
    }
    Ok(roots)
}

fn parse_sweep(raw: &str) -> anyhow::Result<Duration> {
    match raw.parse::<u64>() {
        Ok(secs) if (1..=MAX_SWEEP_SECS).contains(&secs) => Ok(Duration::from_secs(secs)),
        _ => anyhow::bail!("invalid {SWEEP_SECS_VAR}: a whole number of seconds from 1 to {MAX_SWEEP_SECS}"),
    }
}

/// The client TLS of `url`, the value of `name`: the ring provider, ALPN `alpn`, verified against
/// `trust`; `system` is asked only for `Trust::System`.
fn tls(name: &str, url: &Uri, trust: Trust, system: &SystemTrust, alpn: &[u8]) -> anyhow::Result<Tls> {
    let host = url
        .host()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|e| anyhow::anyhow!("invalid {name}: {host} is no TLS server name: {e}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow::anyhow!("{name} TLS: {e}"))?;
    let own_ca = matches!(trust, Trust::Anchor(_));
    let builder = match trust {
        Trust::Anchor(roots) => builder.with_root_certificates(roots),
        Trust::System => {
            let verifier = system(provider).map_err(|e| anyhow::anyhow!("{name} TLS: the OS trust store: {e}"))?;
            builder.dangerous().with_custom_certificate_verifier(verifier)
        }
    };
    let mut config = builder.with_no_client_auth();
    config.alpn_protocols = vec![alpn.to_vec()];
    Ok(Tls {
        config: Arc::new(config),
        server_name,
        own_ca,
    })
}
