use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::{Certificate, Method, RequestBuilder, Response};
use url::{Host, Url};

use crate::guard::{SchemePolicy, Target};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Builds a [`PinnedClient`] for one [`Target`].
pub struct ClientBuilder {
    target: Target,
    timeout: Duration,
    connect_timeout: Duration,
    roots: Vec<Certificate>,
}

impl ClientBuilder {
    /// A builder for `target`, with a 10 s whole-call timeout and a 5 s connect timeout.
    pub fn new(target: Target) -> ClientBuilder {
        ClientBuilder {
            target,
            timeout: DEFAULT_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            roots: Vec::new(),
        }
    }

    /// The limit on a whole call, connect through body.
    pub fn timeout(mut self, timeout: Duration) -> ClientBuilder {
        self.timeout = timeout;
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> ClientBuilder {
        self.connect_timeout = timeout;
        self
    }

    /// Trusts `cert` as a root beside the built-in roots.
    pub fn add_root_certificate(mut self, cert: Certificate) -> ClientBuilder {
        self.roots.push(cert);
        self
    }

    /// A client that connects only to the target's validated addresses: it resolves no name
    /// itself, ignores the proxy env, follows no redirect and, under
    /// [`SchemePolicy::HttpsOnly`] validation, speaks only HTTPS.
    pub fn build(self) -> Result<PinnedClient, reqwest::Error> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout)
            .connect_timeout(self.connect_timeout)
            .https_only(self.target.policy() == SchemePolicy::HttpsOnly)
            .dns_resolver(Arc::new(NoResolve));
        if let Some(Host::Domain(name)) = self.target.url().host() {
            builder = builder.resolve_to_addrs(name, self.target.addrs());
        }
        for cert in self.roots {
            builder = builder.add_root_certificate(cert);
        }
        Ok(PinnedClient {
            http: builder.build().map_err(reqwest::Error::without_url)?,
            target: self.target,
        })
    }
}

struct NoResolve;

impl Resolve for NoResolve {
    fn resolve(&self, name: Name) -> Resolving {
        let error = format!("outbound: {} is not the validated host", name.as_str());
        Box::pin(async move { Err(error.into()) })
    }
}

/// An HTTP client pinned to one validated [`Target`].
pub struct PinnedClient {
    http: reqwest::Client,
    target: Target,
}

impl PinnedClient {
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// A request to `url`, which must have the target's scheme, host and port; `None` otherwise.
    /// Send it with [`PinnedClient::send`]; a caller sending it itself strips the URL from the
    /// error with [`reqwest::Error::without_url`], since a webhook URL may hold a secret.
    pub fn request(&self, method: Method, url: &Url) -> Option<RequestBuilder> {
        self.target
            .same_origin(url)
            .then(|| self.http.request(method, url.clone()))
    }

    /// Sends `request`; the error carries no URL.
    pub async fn send(&self, request: RequestBuilder) -> Result<Response, reqwest::Error> {
        request.send().await.map_err(reqwest::Error::without_url)
    }
}

/// Why [`read_capped`] returned no body. `Read` from [`read_capped`] carries no URL.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("the body is over {cap} bytes")]
    TooLarge { cap: usize },
    #[error("read the body: {0}")]
    Read(#[from] reqwest::Error),
}

/// Reads the body up to `cap` bytes and stops there; answers those bytes and whether the body
/// went on past them.
pub async fn read_prefix(response: &mut Response, cap: usize) -> Result<(Vec<u8>, bool), ReadError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(reqwest::Error::without_url)? {
        let room = cap - body.len();
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            return Ok((body, true));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((body, false))
}

/// Reads the body chunk by chunk and refuses it once it passes `cap` bytes, before holding more.
pub async fn read_capped(response: &mut Response, cap: usize) -> Result<Vec<u8>, ReadError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(reqwest::Error::without_url)? {
        if body.len() + chunk.len() > cap {
            return Err(ReadError::TooLarge { cap });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
