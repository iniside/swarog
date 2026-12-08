//! The portal's configuration: typed, read once from the environment in `main`. A missing
//! or unusable required value fails startup. The client secret comes from the environment
//! only (never argv) and never reaches a log: [`ClientSecret`] prints redacted.

use std::net::SocketAddr;
use std::path::PathBuf;

use url::Url;

/// The issuer URL of Swarog's OIDC provider (`.../accounts/oidc`).
pub(crate) const ISSUER: &str = "PORTAL_OIDC_ISSUER";
/// The portal's confidential client id at the issuer.
pub(crate) const CLIENT_ID: &str = "PORTAL_OIDC_CLIENT_ID";
/// The portal's client secret.
pub(crate) const CLIENT_SECRET: &str = "PORTAL_OIDC_CLIENT_SECRET";
/// The redirect URI registered for the client, byte for byte.
pub(crate) const REDIRECT_URI: &str = "PORTAL_OIDC_REDIRECT_URI";
/// The loreserver gRPC URL (`http` or `https`).
pub(crate) const LORE_GRPC_URL: &str = "PORTAL_LORE_GRPC_URL";
/// Optional PEM file whose certificates replace the system roots for an `https` loreserver.
pub(crate) const LORE_GRPC_CA_FILE: &str = "PORTAL_LORE_GRPC_CA_FILE";
/// The host users clone from, shown on a repository page.
pub(crate) const CLONE_HOST: &str = "PORTAL_CLONE_HOST";
/// The socket address the portal listens on.
pub(crate) const LISTEN_ADDR: &str = "PORTAL_LISTEN_ADDR";
/// `0`, `false` or `off` drops the Secure flag of the portal's cookies (local development).
pub(crate) const COOKIE_SECURE: &str = "PORTAL_COOKIE_SECURE";

/// Every variable whose absence fails startup.
pub(crate) const REQUIRED: [&str; 7] =
    [ISSUER, CLIENT_ID, CLIENT_SECRET, REDIRECT_URI, LORE_GRPC_URL, CLONE_HOST, LISTEN_ADDR];

/// The portal's configuration.
#[derive(Debug)]
pub(crate) struct Config {
    #[expect(dead_code, reason = "the sign-in reads it")]
    pub(crate) issuer: Url,
    #[expect(dead_code, reason = "the sign-in reads it")]
    pub(crate) client_id: String,
    #[expect(dead_code, reason = "the sign-in reads it")]
    pub(crate) client_secret: ClientSecret,
    #[expect(dead_code, reason = "the sign-in reads it")]
    pub(crate) redirect_uri: Url,
    #[expect(dead_code, reason = "the Lore client reads it")]
    pub(crate) lore_grpc_url: Url,
    #[expect(dead_code, reason = "the Lore client reads it")]
    pub(crate) lore_grpc_ca_file: Option<PathBuf>,
    #[expect(dead_code, reason = "the repository page reads it")]
    pub(crate) clone_host: String,
    pub(crate) listen: SocketAddr,
    pub(crate) cookie_secure: bool,
}

/// The client secret; its `Debug` never prints the value.
pub(crate) struct ClientSecret(String);

impl ClientSecret {
    /// The secret itself, for the token endpoint's client authentication only.
    #[expect(dead_code, reason = "the sign-in reads it")]
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ClientSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientSecret(<redacted>)")
    }
}

/// Why the configuration is unusable.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum ConfigError {
    #[error("{0} is required")]
    Missing(&'static str),
    #[error("{name} is invalid: {reason}")]
    Invalid { name: &'static str, reason: String },
}

impl Config {
    /// Reads the configuration from the process environment.
    pub(crate) fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `get`, which answers a variable's value or `None`
    /// when it is unset. A blank value counts as unset.
    pub(crate) fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let value = |name: &'static str| get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let required = |name: &'static str| value(name).ok_or(ConfigError::Missing(name));
        let invalid = |name: &'static str, reason: String| ConfigError::Invalid { name, reason };
        let web_url = |name: &'static str| -> Result<Url, ConfigError> {
            let url = Url::parse(&required(name)?).map_err(|e| invalid(name, e.to_string()))?;
            match url.scheme() {
                "http" | "https" => Ok(url),
                other => Err(invalid(name, format!("scheme `{other}` is not http or https"))),
            }
        };

        let issuer = web_url(ISSUER)?;
        let client_id = required(CLIENT_ID)?;
        // The secret is used as given: only a blank one counts as unset.
        let client_secret = ClientSecret(
            get(CLIENT_SECRET).filter(|v| !v.trim().is_empty()).ok_or(ConfigError::Missing(CLIENT_SECRET))?,
        );
        let redirect_uri = web_url(REDIRECT_URI)?;
        let lore_grpc_url = web_url(LORE_GRPC_URL)?;
        let lore_grpc_ca_file = value(LORE_GRPC_CA_FILE).map(PathBuf::from);
        if lore_grpc_ca_file.is_some() && lore_grpc_url.scheme() != "https" {
            return Err(invalid(LORE_GRPC_CA_FILE, format!("needs an https {LORE_GRPC_URL}")));
        }
        let clone_host = required(CLONE_HOST)?;
        let listen = required(LISTEN_ADDR)?
            .parse::<SocketAddr>()
            .map_err(|e| invalid(LISTEN_ADDR, e.to_string()))?;
        let cookie_secure = match value(COOKIE_SECURE).map(|v| v.to_ascii_lowercase()).as_deref() {
            None | Some("1" | "true" | "on") => true,
            Some("0" | "false" | "off") => false,
            Some(other) => {
                return Err(invalid(COOKIE_SECURE, format!("`{other}` is not 0/false/off or 1/true/on")));
            }
        };
        Ok(Config {
            issuer,
            client_id,
            client_secret,
            redirect_uri,
            lore_grpc_url,
            lore_grpc_ca_file,
            clone_host,
            listen,
            cookie_secure,
        })
    }
}
