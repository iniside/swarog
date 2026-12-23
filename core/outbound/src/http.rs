//! The one place a production HTTP client starts. Cargo unifies reqwest's features over a whole
//! binary, and a feature another crate turns on changes the defaults of every client: the OS trust
//! store, HTTP/2 and the OS proxy settings arrive that way through Lore's crates. Each default is
//! therefore stated here, and archcheck rule 26 keeps `reqwest::Client` constructors out of the
//! rest of the production source.

use std::ffi::OsString;

use reqwest::{NoProxy, Proxy};

/// A builder that trusts the bundled webpki roots alone, speaks HTTP/1.1 and uses no proxy. The
/// caller adds its own timeouts, redirect policy, extra roots and resolver.
pub fn http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .tls_built_in_webpki_certs(true)
        .http1_only()
        .no_proxy()
}

/// [`http_builder`] with the proxies `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` name
/// (or their lower-case forms), never the ones of the OS settings.
pub fn http_builder_env_proxy() -> reqwest::ClientBuilder {
    with_proxies(http_builder(), &|name| std::env::var_os(name))
}

pub(crate) fn with_proxies(
    mut builder: reqwest::ClientBuilder,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> reqwest::ClientBuilder {
    // Under CGI a request header named `Proxy` arrives as `HTTP_PROXY`.
    if env("REQUEST_METHOD").is_some() {
        return builder;
    }
    let first = |names: [&str; 2]| names.into_iter().find_map(|name| env(name)?.into_string().ok());
    let all = first(["ALL_PROXY", "all_proxy"]);
    let bypass = first(["NO_PROXY", "no_proxy"]);
    let follow = |names: [&str; 2], proxy_for: fn(&str) -> reqwest::Result<Proxy>| {
        let own = first(names).and_then(|url| proxy_for(&url).ok());
        own.or_else(|| proxy_for(all.as_deref()?).ok())
            .map(|proxy| proxy.no_proxy(bypass.as_deref().and_then(NoProxy::from_string)))
    };
    let proxies = [
        follow(["HTTP_PROXY", "http_proxy"], |url| Proxy::http(url)),
        follow(["HTTPS_PROXY", "https_proxy"], |url| Proxy::https(url)),
    ];
    for proxy in proxies.into_iter().flatten() {
        builder = builder.proxy(proxy);
    }
    builder
}
