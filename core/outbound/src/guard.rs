use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use ipnet::IpNet;
use url::{Host, Url};

/// The schemes [`Guard::validate`] accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemePolicy {
    HttpsOnly,
    HttpOrHttps,
}

/// The networks an operator lets through although they are loopback, private, link-local or
/// shared. A metadata address stays refused whatever the allowlist names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowlist(Vec<IpNet>);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("allowlist entry {entry:?} is neither an IP address nor a CIDR network")]
pub struct AllowlistError {
    pub entry: String,
}

impl Allowlist {
    pub fn new(nets: Vec<IpNet>) -> Allowlist {
        Allowlist(nets)
    }

    /// Comma- or whitespace-separated addresses and CIDR networks; blank is the empty allowlist.
    pub fn parse(raw: &str) -> Result<Allowlist, AllowlistError> {
        raw.split(|c: char| c == ',' || c.is_whitespace())
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                IpNet::from_str(entry)
                    .or_else(|_| IpAddr::from_str(entry).map(IpNet::from))
                    .map_err(|_| AllowlistError {
                        entry: entry.to_string(),
                    })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Allowlist)
    }

    fn admits(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|net| net.contains(&ip))
    }
}

/// Why a URL was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Refused {
    #[error("not a URL: {0}")]
    Url(String),
    #[error("scheme {0:?} is not allowed here")]
    Scheme(String),
    #[error("the URL has no host")]
    NoHost,
    #[error("resolve {host}: {error}")]
    Resolve { host: String, error: String },
    #[error("{host} resolves to no address")]
    NoAddress { host: String },
    #[error("{host} resolves to {ip}, a {class} address")]
    Address {
        host: String,
        ip: IpAddr,
        class: &'static str,
    },
}

/// A URL that passed [`Guard::validate`] and the addresses its host resolved to then. Its
/// `Debug` shows the scheme, host and port, never the userinfo, path or query.
#[derive(Clone)]
pub struct Target {
    url: Url,
    addrs: Vec<SocketAddr>,
    policy: SchemePolicy,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("scheme", &self.url.scheme())
            .field("host", &self.url.host_str())
            .field("port", &self.url.port_or_known_default())
            .field("addrs", &self.addrs)
            .field("policy", &self.policy)
            .finish()
    }
}

impl Target {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    pub fn policy(&self) -> SchemePolicy {
        self.policy
    }

    pub(crate) fn same_origin(&self, url: &Url) -> bool {
        self.url.scheme() == url.scheme()
            && self.url.host_str() == url.host_str()
            && self.url.port_or_known_default() == url.port_or_known_default()
    }
}

pub(crate) type Resolving<'a> = Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + 'a>>;

pub(crate) trait Resolve: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> Resolving<'a>;
}

struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> Resolving<'a> {
        Box::pin(async move { Ok(tokio::net::lookup_host((host, port)).await?.collect()) })
    }
}

/// The SSRF guard: validates URLs against the allowlist with the system resolver.
#[derive(Clone)]
pub struct Guard {
    allowlist: Allowlist,
    resolver: Arc<dyn Resolve>,
}

impl Guard {
    pub fn new(allowlist: Allowlist) -> Guard {
        Guard {
            allowlist,
            resolver: Arc::new(SystemResolver),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_resolver(allowlist: Allowlist, resolver: Arc<dyn Resolve>) -> Guard {
        Guard { allowlist, resolver }
    }

    /// Parses `url`, refuses a scheme `policy` does not allow, and resolves the host once;
    /// refuses the URL when any address it resolves to is refused: a metadata, unspecified,
    /// broadcast or multicast address always, a loopback, private, link-local or shared one
    /// unless the allowlist names it. The [`Target`] holds the addresses a [`crate::ClientBuilder`]
    /// client connects to.
    pub async fn validate(&self, url: &str, policy: SchemePolicy) -> Result<Target, Refused> {
        let url = Url::parse(url).map_err(|error| Refused::Url(error.to_string()))?;
        match (url.scheme(), policy) {
            ("https", _) | ("http", SchemePolicy::HttpOrHttps) => {}
            (scheme, _) => return Err(Refused::Scheme(scheme.to_string())),
        }
        let port = url.port_or_known_default().ok_or(Refused::NoHost)?;
        let (host, addrs) = match url.host().ok_or(Refused::NoHost)? {
            Host::Ipv4(ip) => (ip.to_string(), vec![SocketAddr::new(IpAddr::V4(ip), port)]),
            Host::Ipv6(ip) => (ip.to_string(), vec![SocketAddr::new(IpAddr::V6(ip), port)]),
            Host::Domain(name) => {
                let addrs = self
                    .resolver
                    .resolve(name, port)
                    .await
                    .map_err(|error| Refused::Resolve {
                        host: name.to_string(),
                        error: error.to_string(),
                    })?;
                (name.to_string(), addrs)
            }
        };
        if addrs.is_empty() {
            return Err(Refused::NoAddress { host });
        }
        for addr in &addrs {
            let ip = addr.ip();
            let seen = embedded_v4(ip);
            let refused = match classify(seen) {
                Class::Public => None,
                Class::Metadata => Some("metadata"),
                Class::Never(class) => Some(class),
                Class::Allowlistable(_) if self.allowlist.admits(seen) => None,
                Class::Allowlistable(class) => Some(class),
            };
            if let Some(class) = refused {
                return Err(Refused::Address { host, ip, class });
            }
        }
        Ok(Target { url, addrs, policy })
    }
}

enum Class {
    Public,
    Metadata,
    Allowlistable(&'static str),
    Never(&'static str),
}

const METADATA: [IpAddr; 4] = [
    IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    IpAddr::V4(Ipv4Addr::new(169, 254, 170, 2)),
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
    IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)),
];

/// The IPv4 address an IPv6 one carries: IPv4-mapped (::ffff:a.b.c.d), IPv4-compatible
/// (::a.b.c.d, not :: or ::1), NAT64 (64:ff9b::/96) or 6to4 (2002::/16); any other address as is.
fn embedded_v4(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else {
        return ip;
    };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return IpAddr::V4(v4);
    }
    let s = v6.segments();
    let low = |hi: u16, lo: u16| IpAddr::V4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    if s[..6] == [0; 6] && !v6.is_unspecified() && !v6.is_loopback() {
        low(s[6], s[7])
    } else if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        low(s[6], s[7])
    } else if s[0] == 0x2002 {
        low(s[1], s[2])
    } else {
        ip
    }
}

fn classify(ip: IpAddr) -> Class {
    if METADATA.contains(&ip) {
        return Class::Metadata;
    }
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            if v4.is_unspecified() || a == 0 {
                Class::Never("unspecified")
            } else if v4.is_broadcast() {
                Class::Never("broadcast")
            } else if v4.is_multicast() {
                Class::Never("multicast")
            } else if v4.is_loopback() {
                Class::Allowlistable("loopback")
            } else if v4.is_private() {
                Class::Allowlistable("private")
            } else if v4.is_link_local() {
                Class::Allowlistable("link-local")
            } else if a == 100 && (64..128).contains(&b) {
                Class::Allowlistable("shared")
            } else {
                Class::Public
            }
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            if v6.is_unspecified() {
                Class::Never("unspecified")
            } else if v6.is_multicast() {
                Class::Never("multicast")
            } else if v6.is_loopback() {
                Class::Allowlistable("loopback")
            } else if first & 0xfe00 == 0xfc00 {
                Class::Allowlistable("private")
            } else if first & 0xffc0 == 0xfe80 {
                Class::Allowlistable("link-local")
            } else {
                Class::Public
            }
        }
    }
}
