//! The portal's configuration: typed, read once from the environment in `main`. A missing
//! or unusable required value fails startup. The client secrets and the gateway API key come from
//! the environment only (never argv) and never reach a log: [`ClientSecret`] prints redacted.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use url::Url;

/// The issuer URL of Swarog's OIDC provider (`.../accounts/oidc`).
pub(crate) const ISSUER: &str = "PORTAL_OIDC_ISSUER";
/// The portal's confidential client id at the issuer.
pub(crate) const CLIENT_ID: &str = "PORTAL_OIDC_CLIENT_ID";
/// The portal's client secret.
pub(crate) const CLIENT_SECRET: &str = "PORTAL_OIDC_CLIENT_SECRET";
/// The redirect URI registered for the client, byte for byte; its path is the portal's `/callback`.
pub(crate) const REDIRECT_URI: &str = "PORTAL_OIDC_REDIRECT_URI";
/// The path the portal serves the issuer's redirect on.
pub(crate) const CALLBACK_PATH: &str = "/callback";
/// The loreserver gRPC URL (`http` or `https`).
pub(crate) const LORE_GRPC_URL: &str = "PORTAL_LORE_GRPC_URL";
/// Optional PEM file whose certificates replace the system roots for an `https` loreserver.
pub(crate) const LORE_GRPC_CA_FILE: &str = "PORTAL_LORE_GRPC_CA_FILE";
/// A repository's resource URL at the issuer with `{id}` where its hex id goes, the same value as
/// Swarog's `LORE_RESOURCE_TEMPLATE`: the resource the token exchange asks a repository's token for.
pub(crate) const LORE_RESOURCE_TEMPLATE: &str = "PORTAL_LORE_RESOURCE_TEMPLATE";
/// The placeholder of [`LORE_RESOURCE_TEMPLATE`] a repository's id replaces.
pub(crate) const RESOURCE_ID_PLACEHOLDER: &str = "{id}";
/// The host users clone from, shown on a repository page.
pub(crate) const CLONE_HOST: &str = "PORTAL_CLONE_HOST";
/// The socket address the portal listens on.
pub(crate) const LISTEN_ADDR: &str = "PORTAL_LISTEN_ADDR";
/// `0`, `false` or `off` drops the Secure flag of the portal's cookies (local development).
pub(crate) const COOKIE_SECURE: &str = "PORTAL_COOKIE_SECURE";
/// Optional comma-separated CIDRs or IPs of the proxies whose `X-Forwarded-For` names the client.
pub(crate) const TRUSTED_PROXIES: &str = "PORTAL_TRUSTED_PROXIES";
/// Optional name of the deployment, shown on the sign-in page and in the shell.
pub(crate) const DEPLOYMENT_NAME: &str = "PORTAL_DEPLOYMENT_NAME";
/// Optional name the sign-in heading signs in to ("Sign in to <name>"); unset falls back to the deployment name.
pub(crate) const DISPLAY_NAME: &str = "PORTAL_DISPLAY_NAME";
/// The anonymous client's id at the issuer; set with [`PUBLIC_CLIENT_SECRET`] (both or neither), it
/// opens the browse pages to visitors without a session.
pub(crate) const PUBLIC_CLIENT_ID: &str = "PORTAL_PUBLIC_CLIENT_ID";
/// The anonymous client's secret.
pub(crate) const PUBLIC_CLIENT_SECRET: &str = "PORTAL_PUBLIC_CLIENT_SECRET";
/// The base URL of Swarog's gateway, whose lorehub and review user ops (`POST /lorehub/...`, `POST /review/...`)
/// the portal calls with the signed-in user's access token. Required: login is always configured, and the login token's
/// audience `swarog` is one lorehub's gRPC refuses.
pub(crate) const GATEWAY_URL: &str = "PORTAL_GATEWAY_URL";
/// The API key the portal sends as `X-Api-Key` on every gateway call; required with [`GATEWAY_URL`].
pub(crate) const API_KEY: &str = "PORTAL_API_KEY";

/// The portal's configuration.
#[derive(Debug)]
pub(crate) struct Config {
    pub(crate) issuer: Url,
    pub(crate) client_id: String,
    pub(crate) client_secret: ClientSecret,
    pub(crate) redirect_uri: Url,
    pub(crate) lore_grpc_url: Url,
    pub(crate) lore_grpc_ca_file: Option<PathBuf>,
    pub(crate) lore_resource_template: String,
    pub(crate) clone_host: String,
    pub(crate) listen: SocketAddr,
    pub(crate) cookie_secure: bool,
    pub(crate) trusted_proxies: Vec<IpNet>,
    pub(crate) deployment_name: Option<String>,
    pub(crate) display_name: Option<String>,
    /// The anonymous client; `None` keeps every browse page behind a session.
    pub(crate) public_client: Option<PublicClient>,
    pub(crate) gateway_url: Url,
    pub(crate) api_key: ClientSecret,
}

/// The confidential client whose `client_credentials` tokens read the public repositories.
#[derive(Debug)]
pub(crate) struct PublicClient {
    pub(crate) id: String,
    pub(crate) secret: ClientSecret,
}

/// A secret (a client secret or the gateway API key); its `Debug` never prints the value.
pub(crate) struct ClientSecret(String);

impl ClientSecret {
    /// The secret itself, for the token endpoint's client authentication or the gateway's
    /// `X-Api-Key` header only.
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
            get(CLIENT_SECRET)
                .filter(|v| !v.trim().is_empty())
                .ok_or(ConfigError::Missing(CLIENT_SECRET))?,
        );
        let redirect_uri = web_url(REDIRECT_URI)?;
        if redirect_uri.path() != CALLBACK_PATH {
            return Err(invalid(REDIRECT_URI, format!("the path is not {CALLBACK_PATH}")));
        }
        let lore_grpc_url = web_url(LORE_GRPC_URL)?;
        let lore_grpc_ca_file = value(LORE_GRPC_CA_FILE).map(PathBuf::from);
        if lore_grpc_ca_file.is_some() && lore_grpc_url.scheme() != "https" {
            return Err(invalid(LORE_GRPC_CA_FILE, format!("needs an https {LORE_GRPC_URL}")));
        }
        let lore_resource_template = required(LORE_RESOURCE_TEMPLATE)?;
        resource_template(&lore_resource_template).map_err(|reason| invalid(LORE_RESOURCE_TEMPLATE, reason))?;
        let clone_host = required(CLONE_HOST)?;
        let listen = required(LISTEN_ADDR)?
            .parse::<SocketAddr>()
            .map_err(|e| invalid(LISTEN_ADDR, e.to_string()))?;
        let cookie_secure = match value(COOKIE_SECURE).map(|v| v.to_ascii_lowercase()).as_deref() {
            None | Some("1" | "true" | "on") => true,
            Some("0" | "false" | "off") => false,
            Some(other) => {
                return Err(invalid(
                    COOKIE_SECURE,
                    format!("`{other}` is not 0/false/off or 1/true/on"),
                ));
            }
        };
        let trusted_proxies = match value(TRUSTED_PROXIES) {
            Some(list) => trusted_proxies(&list).map_err(|reason| invalid(TRUSTED_PROXIES, reason))?,
            None => Vec::new(),
        };
        let deployment_name = value(DEPLOYMENT_NAME);
        let display_name = value(DISPLAY_NAME);
        let public_secret = get(PUBLIC_CLIENT_SECRET).filter(|v| !v.trim().is_empty());
        let public_client = match (value(PUBLIC_CLIENT_ID), public_secret) {
            (Some(id), Some(secret)) => Some(PublicClient {
                id,
                secret: ClientSecret(secret),
            }),
            (None, None) => None,
            (Some(_), None) => return Err(ConfigError::Missing(PUBLIC_CLIENT_SECRET)),
            (None, Some(_)) => return Err(ConfigError::Missing(PUBLIC_CLIENT_ID)),
        };
        let gateway_url = web_url(GATEWAY_URL)?;
        let api_key = ClientSecret(required(API_KEY)?);
        // A header value: visible ASCII only; the reason never quotes the key.
        if !api_key.0.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid(
                API_KEY,
                "it holds a character other than visible ASCII".to_string(),
            ));
        }
        Ok(Config {
            issuer,
            client_id,
            client_secret,
            redirect_uri,
            lore_grpc_url,
            lore_grpc_ca_file,
            lore_resource_template,
            clone_host,
            listen,
            cookie_secure,
            trusted_proxies,
            deployment_name,
            display_name,
            public_client,
            gateway_url,
            api_key,
        })
    }

    /// The resource the token exchange asks for to reach the repository whose hex id is `id`.
    pub(crate) fn repo_resource(&self, id: &str) -> String {
        self.lore_resource_template.replacen(RESOURCE_ID_PLACEHOLDER, id, 1)
    }
}

/// Checks `template`: it holds [`RESOURCE_ID_PLACEHOLDER`] exactly once, and with an id there
/// it is an http or https URL.
fn resource_template(template: &str) -> Result<(), String> {
    let count = template.matches(RESOURCE_ID_PLACEHOLDER).count();
    if count != 1 {
        return Err(format!("it holds {RESOURCE_ID_PLACEHOLDER} {count} times, not once"));
    }
    let url = Url::parse(&template.replacen(RESOURCE_ID_PLACEHOLDER, "0", 1)).map_err(|e| e.to_string())?;
    match url.scheme() {
        "http" | "https" => Ok(()),
        other => Err(format!("scheme `{other}` is not http or https")),
    }
}

/// The networks of `list`: comma-separated CIDRs or IPs (a bare IP is that one host); blank
/// items are skipped and any other item that does not parse is an error.
fn trusted_proxies(list: &str) -> Result<Vec<IpNet>, String> {
    let item = |item: &str| -> Result<IpNet, String> {
        if let Ok(net) = item.parse::<IpNet>() {
            return Ok(net);
        }
        match item.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => Ok(IpNet::V4(Ipv4Net::from(ip))),
            Ok(IpAddr::V6(ip)) => Ok(IpNet::V6(Ipv6Net::from(ip))),
            Err(_) => Err(format!("`{item}` is not a CIDR or an IP")),
        }
    };
    list.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(item)
        .collect()
}
