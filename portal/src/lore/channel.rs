//! The channel to loreserver. TLS is the portal's own (rustls on ring, ALPN `h2`) through a
//! custom connector, so the endpoint dials a plain URI and every request carries the configured
//! URL's scheme and authority as its origin; `http` is HTTP/2 with prior knowledge (h2c).

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::RootCertStore;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tonic::codegen::http::Uri;
use tonic::codegen::Service;
use tonic::transport::{Channel, Endpoint};
use url::Url;

/// How often the channel pings loreserver, idle or not, and how long it waits for the answer
/// before it drops the connection.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);

/// A channel to `url`, dialed on first use with each dial bounded by `connect`.
pub(super) fn connect(url: &Url, ca_file: Option<&Path>, connect: Duration) -> anyhow::Result<Channel> {
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("lore: {url} has no host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| anyhow::anyhow!("lore: {url} has no port"))?;
    let authority = format!("{host}:{port}");
    let tls = match (url.scheme(), ca_file) {
        ("https", _) => Some(tls(host, ca_file)?),
        ("http", None) => None,
        ("http", Some(_)) => anyhow::bail!("lore: a CA file needs an https URL"),
        (other, _) => anyhow::bail!("lore: scheme `{other}` is not http or https"),
    };
    let plain: Uri = format!("http://{authority}").parse()?;
    let origin: Uri = format!("{}://{authority}", url.scheme()).parse()?;
    Ok(Endpoint::from(plain)
        .origin(origin)
        .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
        .keep_alive_timeout(KEEPALIVE_TIMEOUT)
        .keep_alive_while_idle(true)
        .connect_with_connector_lazy(Connector { tls, connect }))
}

/// The client TLS for `host`: ALPN `h2`, verified against exactly the certificates of `ca_file`
/// when given, else against the OS's own verifier and trust store.
fn tls(host: &str, ca_file: Option<&Path>) -> anyhow::Result<(TlsConnector, ServerName<'static>)> {
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let server_name = ServerName::try_from(name.to_owned())
        .map_err(|e| anyhow::anyhow!("lore: {name} is no TLS server name: {e}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow::anyhow!("lore TLS: {e}"))?;
    let builder = match ca_file {
        Some(path) => builder.with_root_certificates(read_ca(path)?),
        None => {
            let verifier = rustls_platform_verifier::Verifier::new(provider)
                .map_err(|e| anyhow::anyhow!("lore TLS: the OS trust store: {e}"))?;
            builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier))
        }
    };
    let mut config = builder.with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    Ok((TlsConnector::from(Arc::new(config)), server_name))
}

/// A root store holding exactly the PEM certificates of `path`; none, or an unreadable file,
/// fails startup.
fn read_ca(path: &Path) -> anyhow::Result<RootCertStore> {
    let shown = path.display();
    let pem = std::fs::read(path).map_err(|e| anyhow::anyhow!("lore CA file {shown}: {e}"))?;
    let certs = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("lore CA file {shown} is not PEM: {e}"))?;
    if certs.is_empty() {
        anyhow::bail!("lore CA file {shown} holds no certificate");
    }
    let mut roots = RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .map_err(|e| anyhow::anyhow!("lore CA file {shown}: no trust anchor: {e}"))?;
    }
    Ok(roots)
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// Dials the endpoint's host and port over TCP, then TLS when the URL is `https`, the two
/// together bounded by `connect`. The bound lives here, not in `Endpoint::connect_timeout`: tonic
/// wraps this connector's errors as a connect failure (`Unavailable`), but its own timeout's
/// error reaches the caller as `Unknown`.
#[derive(Clone)]
struct Connector {
    tls: Option<(TlsConnector, ServerName<'static>)>,
    connect: Duration,
}

impl Service<Uri> for Connector {
    type Response = TokioIo<Box<dyn Io>>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, io::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let tls = self.tls.clone();
        let connect = self.connect;
        Box::pin(async move {
            let authority = uri
                .authority()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no host to dial"))?
                .to_string();
            let dial = async move {
                let tcp = TcpStream::connect(authority).await?;
                tcp.set_nodelay(true)?;
                let io: Box<dyn Io> = match tls {
                    Some((connector, name)) => Box::new(connector.connect(name, tcp).await?),
                    None => Box::new(tcp),
                };
                Ok(TokioIo::new(io))
            };
            tokio::time::timeout(connect, dial)
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the dial to loreserver timed out"))?
        })
    }
}
