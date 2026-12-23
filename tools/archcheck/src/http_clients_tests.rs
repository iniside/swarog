use super::http_clients::client_makers;

#[test]
fn every_way_to_make_a_client_is_seen() {
    for (text, what) in [
        ("let c = reqwest::Client::new();", "reqwest::Client::new"),
        ("let c = reqwest::Client::builder();", "reqwest::Client::builder"),
        (
            "let c = reqwest\n    ::Client /* x */ ::default();",
            "reqwest::Client::default",
        ),
        ("let c = ::reqwest::ClientBuilder::new();", "reqwest::ClientBuilder"),
        ("reqwest::get(url).await", "reqwest::get"),
        ("reqwest::blocking::Client::new()", "reqwest::blocking"),
        ("use reqwest::Client;", "reqwest::Client"),
        ("use reqwest::{Method, ClientBuilder as B};", "reqwest::ClientBuilder"),
        ("use reqwest::*;", "reqwest::*"),
        ("use reqwest as http;", "reqwest::self"),
        ("use reqwest::{self as http};", "reqwest::self"),
        ("use {serde::Serialize, reqwest::Client};", "reqwest::Client"),
    ] {
        let found: Vec<String> = client_makers(text).into_iter().map(|(_, what)| what).collect();
        assert_eq!(found, [what], "{text}");
    }
    assert_eq!(client_makers("\n\nreqwest::Client::new()")[0].0, 3, "the line");
}

#[test]
fn naming_a_client_or_another_type_makes_none() {
    for text in [
        "struct S { http: reqwest::Client }",
        "fn f(c: &reqwest::Client, m: reqwest::Method) -> reqwest::Result<reqwest::Response> {}",
        "use reqwest::{Method, StatusCode};",
        "// reqwest::Client::new()",
        "let s = \"reqwest::Client::new()\";",
        "let c = outbound::http_builder().build()?;",
        "let c = lorehubrpc::Client::new(caller);",
    ] {
        assert!(client_makers(text).is_empty(), "{text}");
    }
}
