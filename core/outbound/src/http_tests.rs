//! This crate's dev-dependency on reqwest turns on the features Lore's crates bring, so each test
//! first shows that a stock client has the default the builder must not have.

use std::ffi::OsString;
use std::sync::Mutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::http::with_proxies;
use crate::testing::HttpsReceiver;
use crate::{http_builder, http_builder_env_proxy};

/// The tests that set `SSL_CERT_FILE` or build a client that reads it run one at a time.
static CERT_ENV: Mutex<()> = Mutex::new(());

/// `SSL_CERT_FILE`, which stands in for the OS trust store on every platform, naming `pem`.
fn with_os_root<T>(pem: &str, build: impl FnOnce() -> T) -> T {
    let _one = CERT_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let file = std::env::temp_dir().join(format!("outbound-os-root-{}.pem", std::process::id()));
    std::fs::write(&file, pem).expect("write the CA");
    std::env::set_var("SSL_CERT_FILE", &file);
    let built = build();
    std::env::remove_var("SSL_CERT_FILE");
    let _ = std::fs::remove_file(&file);
    built
}

#[tokio::test]
async fn a_root_of_the_os_trust_store_is_not_trusted() {
    let receiver = HttpsReceiver::start().await;
    let (stock, ours, with_proxy) = with_os_root(receiver.ca_pem(), || {
        (
            reqwest::Client::builder().no_proxy().http1_only().build().unwrap(),
            http_builder().build().unwrap(),
            http_builder_env_proxy().no_proxy().build().unwrap(),
        )
    });
    let url = receiver.url("/");
    assert!(
        stock.get(&url).send().await.is_ok(),
        "control: the OS root reaches a stock client"
    );
    assert!(ours.get(&url).send().await.is_err());
    assert!(with_proxy.get(&url).send().await.is_err());
}

#[tokio::test]
async fn http_1_is_spoken_to_a_server_that_prefers_http_2() {
    let receiver = HttpsReceiver::start().await;
    let trusting = |builder: reqwest::ClientBuilder| {
        builder
            .no_proxy()
            .add_root_certificate(receiver.ca_certificate())
            .build()
            .unwrap()
    };
    let url = receiver.url("/");
    let stock = {
        let _one = CERT_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        trusting(reqwest::Client::builder())
    };
    assert!(
        stock.get(&url).send().await.is_err(),
        "control: a stock client takes h2, which the receiver does not speak"
    );
    for builder in [http_builder(), http_builder_env_proxy()] {
        let response = trusting(builder).get(&url).send().await.expect("HTTP/1.1");
        assert_eq!(response.version(), reqwest::Version::HTTP_11);
    }
}

/// A client that holds the OS settings shows them as a proxy even when they name none.
#[test]
fn the_os_proxy_settings_are_not_read() {
    let _one = CERT_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let shown = |builder: reqwest::ClientBuilder| format!("{:?}", builder.build().unwrap());
    assert!(shown(reqwest::Client::builder()).contains("proxies"), "control");
    assert!(!shown(http_builder()).contains("proxies"));
    assert!(!shown(with_proxies(http_builder(), &|_| None)).contains("proxies"));
}

/// Answers every request on a loopback port with `body`.
async fn answering(body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = [0; 4096];
            let _ = stream.read(&mut head).await;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    url
}

#[tokio::test]
async fn the_proxy_variables_are_followed_as_a_stock_client_follows_them() {
    let proxy = answering("proxy").await;
    let other = answering("other").await;
    let origin = answering("origin").await;
    let asked = |vars: Vec<(&'static str, String)>| {
        let env = move |name: &str| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(v));
        let client = with_proxies(http_builder(), &env).build().unwrap();
        let origin = origin.clone();
        async move { client.get(origin).send().await.unwrap().text().await.unwrap() }
    };
    let bare = proxy.trim_start_matches("http://").to_owned();
    assert_eq!(asked(vec![]).await, "origin");
    assert_eq!(asked(vec![("HTTP_PROXY", proxy.clone())]).await, "proxy");
    assert_eq!(asked(vec![("http_proxy", bare)]).await, "proxy", "no scheme means http");
    assert_eq!(asked(vec![("ALL_PROXY", proxy.clone())]).await, "proxy");
    let own_first = vec![("ALL_PROXY", other), ("HTTP_PROXY", proxy.clone())];
    assert_eq!(asked(own_first).await, "proxy");
    assert_eq!(
        asked(vec![("HTTPS_PROXY", proxy.clone())]).await,
        "origin",
        "another scheme"
    );
    let bypassed = vec![("HTTP_PROXY", proxy.clone()), ("NO_PROXY", "127.0.0.1".into())];
    assert_eq!(asked(bypassed).await, "origin");
    let cgi = vec![("HTTP_PROXY", proxy), ("REQUEST_METHOD", "GET".into())];
    assert_eq!(asked(cgi).await, "origin");
}
