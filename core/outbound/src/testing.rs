//! A local HTTPS receiver for tests: a CA minted per receiver, a leaf for `127.0.0.1` it signed,
//! and scripted replies. A client trusts it through [`crate::ClientBuilder::add_root_certificate`]
//! with [`HttpsReceiver::ca_certificate`].

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const MAX_HEAD_BYTES: usize = 64 * 1024;

/// One request the receiver read.
#[derive(Clone, Debug)]
pub struct Received {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    /// The first header named `name`, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// One scripted answer.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn status(status: u16) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Reply {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Reply {
        self.body = body.into();
        self
    }
}

/// The header a repeat is known by, and the answers that were given under its values.
#[derive(Default)]
struct Repeats {
    header: Option<&'static str>,
    given: HashMap<String, Reply>,
}

/// Serves HTTPS on a loopback port until dropped; every connection carries one request.
pub struct HttpsReceiver {
    addr: SocketAddr,
    ca_pem: String,
    received: Arc<Mutex<Vec<Received>>>,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    repeats: Arc<Mutex<Repeats>>,
    task: tokio::task::JoinHandle<()>,
}

impl HttpsReceiver {
    pub async fn start() -> HttpsReceiver {
        let (ca_pem, acceptor) = mint();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let received = Arc::new(Mutex::new(Vec::new()));
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let repeats = Arc::new(Mutex::new(Repeats::default()));
        let task = tokio::spawn({
            let received = received.clone();
            let replies = replies.clone();
            let repeats = repeats.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let acceptor = acceptor.clone();
                    let received = received.clone();
                    let replies = replies.clone();
                    let repeats = repeats.clone();
                    tokio::spawn(async move {
                        let Ok(mut tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        let Some(request) = read_request(&mut tls).await else {
                            return;
                        };
                        let reply = {
                            let mut repeats = repeats.lock().unwrap();
                            let key = repeats.header.and_then(|name| request.header(name)).map(str::to_owned);
                            let given = key.as_ref().and_then(|key| repeats.given.get(key)).cloned();
                            given.unwrap_or_else(|| {
                                let queued = replies.lock().unwrap().pop_front();
                                let reply = queued.unwrap_or_else(|| Reply::status(200));
                                if let Some(key) = key.filter(|_| !(400..500).contains(&reply.status)) {
                                    repeats.given.insert(key, reply.clone());
                                }
                                reply
                            })
                        };
                        received.lock().unwrap().push(request);
                        let _ = tls.write_all(&encode(&reply)).await;
                        let _ = tls.shutdown().await;
                    });
                }
            }
        });
        HttpsReceiver {
            addr,
            ca_pem,
            received,
            replies,
            repeats,
            task,
        }
    }

    /// `https://127.0.0.1:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("https://{}{path}", self.addr)
    }

    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    pub fn ca_certificate(&self) -> reqwest::Certificate {
        reqwest::Certificate::from_pem(self.ca_pem.as_bytes()).expect("the minted CA parses")
    }

    /// Queues `reply` for the next request; with none queued a request gets an empty 200.
    pub fn reply(&self, reply: Reply) {
        self.replies.lock().unwrap().push_back(reply);
    }

    /// From now on a request with a value of `header` that was answered before gets that answer again, a 5xx included,
    /// and takes none from the queue. An answer of 4xx is not kept.
    pub fn repeat_by(&self, header: &'static str) {
        self.repeats.lock().unwrap().header = Some(header);
    }

    /// The requests read so far, oldest first.
    pub fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }
}

impl Drop for HttpsReceiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A CA and a leaf for `127.0.0.1` it signed. The two get distinct common names: a leaf whose
/// subject equals its issuer's reads as self-issued. The ring provider is named explicitly instead
/// of installing a process default that would leak into every other test in the binary.
fn mint() -> (String, TlsAcceptor) {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};

    let ca_key = KeyPair::generate().expect("a CA key");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA parameters");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "outbound testing CA");
    let ca = ca_params.self_signed(&ca_key).expect("the self-signed CA");

    let leaf_key = KeyPair::generate().expect("a leaf key");
    let mut leaf_params = CertificateParams::new(vec!["127.0.0.1".to_string()]).expect("leaf parameters");
    leaf_params
        .distinguished_name
        .push(DnType::CommonName, "outbound testing receiver");
    let leaf = leaf_params
        .signed_by(&leaf_key, &ca, &ca_key)
        .expect("the CA-signed leaf");

    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default versions")
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], key)
        .expect("the leaf and its key form a server identity");
    // Preferring h2, which the receiver does not speak, fails a client that offers it.
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    (ca.pem(), TlsAcceptor::from(Arc::new(config)))
}

async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> Option<Received> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return None;
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut start = lines.next()?.split(' ');
    let method = start.next()?.to_string();
    let path = start.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = vec![0u8; length - body.len()];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Received {
        method,
        path,
        headers,
        body,
    })
}

fn encode(reply: &Reply) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {} Scripted\r\ncontent-length: {}\r\nconnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(&reply.body);
    out
}
