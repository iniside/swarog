use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::guard::{Resolve, Resolving};
use crate::*;

struct Scripted {
    answers: Mutex<VecDeque<Vec<SocketAddr>>>,
    calls: AtomicUsize,
}

impl Scripted {
    fn new(answers: Vec<Vec<&str>>) -> Arc<Scripted> {
        let answers = answers
            .into_iter()
            .map(|addrs| addrs.into_iter().map(|a| a.parse().unwrap()).collect())
            .collect();
        Arc::new(Scripted {
            answers: Mutex::new(answers),
            calls: AtomicUsize::new(0),
        })
    }
}

impl Resolve for Scripted {
    fn resolve<'a>(&'a self, _host: &'a str, port: u16) -> Resolving<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut next = self.answers.lock().unwrap().pop_front().unwrap_or_default();
        next.iter_mut().for_each(|addr| addr.set_port(port));
        Box::pin(async move { Ok(next) })
    }
}

fn guard(allowlist: &str) -> Guard {
    Guard::new(Allowlist::parse(allowlist).unwrap())
}

async fn class_of(guard: &Guard, url: &str) -> Option<&'static str> {
    match guard.validate(url, SchemePolicy::HttpOrHttps).await {
        Ok(_) => None,
        Err(Refused::Address { class, .. }) => Some(class),
        Err(other) => panic!("{url}: {other}"),
    }
}

/// An HTTP/1.1 server on 127.0.0.1 that records each request line and answers `/redirect` with
/// a 302 to `/landed` and anything else with 200.
async fn server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut buf = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..n]);
            }
            let line = String::from_utf8_lossy(&head)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string();
            let reply = if line.contains(" /redirect ") {
                "HTTP/1.1 302 Found\r\nLocation: /landed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789"
            };
            log.lock().unwrap().push(line);
            sock.write_all(reply.as_bytes()).await.unwrap();
            sock.shutdown().await.ok();
        }
    });
    (port, seen)
}

#[tokio::test]
async fn loopback_private_link_local_shared_and_metadata_addresses_are_refused() {
    let g = guard("");
    for (url, class) in [
        ("http://127.0.0.1/", "loopback"),
        ("http://[::1]/", "loopback"),
        ("http://10.0.0.1/", "private"),
        ("http://172.16.0.1/", "private"),
        ("http://192.168.1.1/", "private"),
        ("http://[fd12::1]/", "private"),
        ("http://[::ffff:10.0.0.1]/", "private"),
        ("http://169.254.1.1/", "link-local"),
        ("http://[fe80::1]/", "link-local"),
        ("http://100.64.0.1/", "shared"),
        ("http://169.254.169.254/latest/meta-data", "metadata"),
        ("http://169.254.170.2/", "metadata"),
        ("http://100.100.100.200/", "metadata"),
        ("http://[fd00:ec2::254]/", "metadata"),
        ("http://[::ffff:169.254.169.254]/", "metadata"),
        ("http://[::169.254.169.254]/", "metadata"),
        ("http://[::10.0.0.1]/", "private"),
        ("http://[64:ff9b::a9fe:a9fe]/", "metadata"),
        ("http://[64:ff9b::7f00:1]/", "loopback"),
        ("http://[2002:a9fe:a9fe::]/", "metadata"),
        ("http://[2002:c0a8:101::1]/", "private"),
        ("http://0.0.0.0/", "unspecified"),
        ("http://224.0.0.1/", "multicast"),
        ("http://0x7f.1/", "loopback"),
    ] {
        assert_eq!(class_of(&g, url).await, Some(class), "{url}");
    }
    assert_eq!(class_of(&g, "http://93.184.215.14/").await, None);
}

#[tokio::test]
async fn a_name_is_refused_when_any_address_it_resolves_to_is() {
    let resolver = Scripted::new(vec![vec!["127.0.0.1:80"], vec!["93.184.215.14:443", "10.0.0.7:443"]]);
    let g = Guard::with_resolver(Allowlist::default(), resolver);
    assert_eq!(class_of(&g, "http://localhost/").await, Some("loopback"));
    assert_eq!(class_of(&g, "https://mixed.example/").await, Some("private"));
}

#[tokio::test]
async fn an_allowlisted_private_or_loopback_address_passes() {
    let g = guard("10.0.0.0/8, 127.0.0.1");
    assert_eq!(class_of(&g, "http://10.1.2.3:8069/odoo").await, None);
    assert_eq!(class_of(&g, "http://127.0.0.1:8080/").await, None);
    assert_eq!(class_of(&g, "http://127.0.0.2/").await, Some("loopback"));
    assert_eq!(class_of(&g, "http://192.168.0.1/").await, Some("private"));
    assert_eq!(class_of(&g, "http://[::ffff:10.0.0.5]/").await, None);
}

#[tokio::test]
async fn a_metadata_address_is_refused_even_when_allowlisted() {
    let g = guard("0.0.0.0/0 ::/0 169.254.169.254 fd00:ec2::254");
    for url in [
        "http://169.254.169.254/",
        "http://169.254.170.2/",
        "http://100.100.100.200/",
        "http://[fd00:ec2::254]/",
        "http://[::169.254.169.254]/",
        "http://[64:ff9b::a9fe:a9fe]/",
        "http://[2002:a9fe:a9fe::]/",
    ] {
        assert_eq!(class_of(&g, url).await, Some("metadata"), "{url}");
    }
    assert_eq!(class_of(&g, "http://224.0.0.1/").await, Some("multicast"));
    assert_eq!(class_of(&g, "http://169.254.1.1/").await, None);
}

#[tokio::test]
async fn https_only_refuses_http_and_every_policy_refuses_other_schemes() {
    let g = guard("");
    assert_eq!(
        g.validate("http://93.184.215.14/", SchemePolicy::HttpsOnly)
            .await
            .unwrap_err(),
        Refused::Scheme("http".into())
    );
    assert!(g
        .validate("https://93.184.215.14/", SchemePolicy::HttpsOnly)
        .await
        .is_ok());
    assert_eq!(
        g.validate("ftp://93.184.215.14/", SchemePolicy::HttpOrHttps)
            .await
            .unwrap_err(),
        Refused::Scheme("ftp".into())
    );
    assert!(matches!(
        g.validate("not a url", SchemePolicy::HttpOrHttps).await,
        Err(Refused::Url(_))
    ));
}

#[tokio::test]
async fn the_client_connects_to_the_validated_address_when_a_second_resolution_turns_private() {
    let (port, seen) = server().await;
    let resolver = Scripted::new(vec![vec!["127.0.0.1:0"], vec!["10.0.0.9:0"]]);
    let g = Guard::with_resolver(Allowlist::parse("127.0.0.1").unwrap(), resolver.clone());
    let url = format!("http://shop.test:{port}/hook");
    let target = g.validate(&url, SchemePolicy::HttpOrHttps).await.unwrap();
    assert_eq!(
        g.validate(&url, SchemePolicy::HttpOrHttps).await.unwrap_err(),
        Refused::Address {
            host: "shop.test".into(),
            ip: "10.0.0.9".parse().unwrap(),
            class: "private",
        }
    );
    let client = ClientBuilder::new(target).build().unwrap();
    let response = client
        .request(reqwest::Method::POST, &Url::parse(&url).unwrap())
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        resolver.calls.load(Ordering::SeqCst),
        2,
        "the client resolved the name itself"
    );
    assert_eq!(*seen.lock().unwrap(), vec!["POST /hook HTTP/1.1".to_string()]);
}

#[tokio::test]
async fn the_client_follows_no_redirect_and_refuses_another_origin() {
    let (port, seen) = server().await;
    let target = guard("127.0.0.1")
        .validate(&format!("http://127.0.0.1:{port}/"), SchemePolicy::HttpOrHttps)
        .await
        .unwrap();
    let client = ClientBuilder::new(target).build().unwrap();
    let redirect = Url::parse(&format!("http://127.0.0.1:{port}/redirect")).unwrap();
    let response = client
        .request(reqwest::Method::GET, &redirect)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 302);
    assert_eq!(*seen.lock().unwrap(), vec!["GET /redirect HTTP/1.1".to_string()]);
    for other in [
        format!("http://127.0.0.1:{}/", port + 1),
        format!("http://localhost:{port}/"),
        format!("https://127.0.0.1:{port}/"),
    ] {
        assert!(
            client
                .request(reqwest::Method::GET, &Url::parse(&other).unwrap())
                .is_none(),
            "{other}"
        );
    }
}

#[tokio::test]
async fn the_body_read_stops_past_the_cap() {
    let (port, _) = server().await;
    let target = guard("127.0.0.1")
        .validate(&format!("http://127.0.0.1:{port}/"), SchemePolicy::HttpOrHttps)
        .await
        .unwrap();
    let client = ClientBuilder::new(target).build().unwrap();
    let url = client.target().url().clone();
    let mut response = client
        .request(reqwest::Method::GET, &url)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert!(matches!(
        read_capped(&mut response, 9).await,
        Err(ReadError::TooLarge { cap: 9 })
    ));
    let mut response = client
        .request(reqwest::Method::GET, &url)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(read_capped(&mut response, 10).await.unwrap(), b"0123456789");
}

#[test]
fn an_allowlist_entry_that_is_no_address_or_network_is_refused() {
    assert_eq!(
        Allowlist::parse("10.0.0.0/8, odoo.lan").unwrap_err(),
        AllowlistError {
            entry: "odoo.lan".into()
        }
    );
    assert_eq!(Allowlist::parse(" ").unwrap(), Allowlist::default());
}

const SECRET_PARTS: [&str; 3] = ["u:p", "/x", "q=1"];

fn assert_no_secret(what: &str, text: &str) {
    for part in SECRET_PARTS {
        assert!(!text.contains(part), "{what} shows {part:?}: {text}");
    }
}

#[tokio::test]
async fn a_target_debug_shows_no_userinfo_path_or_query() {
    let resolver = Scripted::new(vec![vec!["93.184.215.14:0"]]);
    let g = Guard::with_resolver(Allowlist::default(), resolver);
    let target = g
        .validate("https://u:p@h.test/x?q=1", SchemePolicy::HttpsOnly)
        .await
        .unwrap();
    let debug = format!("{target:?}");
    assert_no_secret("Target Debug", &debug);
    assert!(debug.contains("h.test"), "{debug}");
}

#[tokio::test]
async fn a_send_error_shows_no_userinfo_path_or_query() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let url = format!("http://u:p@127.0.0.1:{port}/x?q=1");
    let target = guard("127.0.0.1")
        .validate(&url, SchemePolicy::HttpOrHttps)
        .await
        .unwrap();
    let client = ClientBuilder::new(target).build().unwrap();
    let request = client
        .request(reqwest::Method::POST, &Url::parse(&url).unwrap())
        .unwrap();
    let error = client.send(request).await.unwrap_err();
    assert_no_secret("send error", &format!("{error} {error:?}"));
}

#[tokio::test]
async fn a_read_error_shows_no_userinfo_path_or_query() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = sock.read(&mut buf).await.unwrap();
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n01234")
            .await
            .unwrap();
        sock.shutdown().await.ok();
    });
    let url = format!("http://u:p@127.0.0.1:{port}/x?q=1");
    let target = guard("127.0.0.1")
        .validate(&url, SchemePolicy::HttpOrHttps)
        .await
        .unwrap();
    let client = ClientBuilder::new(target).build().unwrap();
    let request = client
        .request(reqwest::Method::GET, &Url::parse(&url).unwrap())
        .unwrap();
    let mut response = client.send(request).await.unwrap();
    let error = read_capped(&mut response, 1000).await.unwrap_err();
    assert!(matches!(error, ReadError::Read(_)), "{error}");
    assert_no_secret("read error", &format!("{error} {error:?}"));
}

#[tokio::test]
async fn a_client_trusts_an_added_root_and_without_it_refuses_the_receiver() {
    let receiver = testing::HttpsReceiver::start().await;
    let guard = Guard::new(Allowlist::parse("127.0.0.1").unwrap());
    let url = Url::parse(&receiver.url("/in")).unwrap();

    let target = guard.validate(url.as_str(), SchemePolicy::HttpsOnly).await.unwrap();
    let untrusting = ClientBuilder::new(target).build().unwrap();
    let request = untrusting.request(reqwest::Method::POST, &url).unwrap().body("x");
    assert!(
        untrusting.send(request).await.is_err(),
        "the minted CA is not a built-in root"
    );
    assert!(receiver.received().is_empty());

    let target = guard.validate(url.as_str(), SchemePolicy::HttpsOnly).await.unwrap();
    let trusting = ClientBuilder::new(target)
        .add_root_certificate(receiver.ca_certificate())
        .build()
        .unwrap();
    let request = trusting.request(reqwest::Method::POST, &url).unwrap().body("hello");
    let response = trusting.send(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let received = receiver.received();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].method, "POST");
    assert_eq!(received[0].path, "/in");
    assert_eq!(received[0].body, b"hello");
}

#[tokio::test]
async fn read_prefix_keeps_the_first_bytes_and_says_whether_the_body_went_on() {
    let receiver = testing::HttpsReceiver::start().await;
    receiver.reply(testing::Reply::status(200).body("0123456789"));
    receiver.reply(testing::Reply::status(200).body("0123456789"));
    let guard = Guard::new(Allowlist::parse("127.0.0.1").unwrap());
    let url = Url::parse(&receiver.url("/in")).unwrap();
    for (cap, want, went_on) in [(4, &b"0123"[..], true), (10, &b"0123456789"[..], false)] {
        let target = guard.validate(url.as_str(), SchemePolicy::HttpsOnly).await.unwrap();
        let client = ClientBuilder::new(target)
            .add_root_certificate(receiver.ca_certificate())
            .build()
            .unwrap();
        let mut response = client
            .send(client.request(reqwest::Method::GET, &url).unwrap())
            .await
            .unwrap();
        let (body, cut) = read_prefix(&mut response, cap).await.unwrap();
        assert_eq!(body, want);
        assert_eq!(cut, went_on);
    }
}
