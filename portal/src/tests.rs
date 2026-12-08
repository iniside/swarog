//! The portal skeleton: configuration, the router's health and asset routes, the shell.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config::{self, Config, ConfigError};
use crate::views::{User, Views};
use crate::{router, Portal};

/// A complete configuration's variables.
pub(crate) fn complete() -> HashMap<&'static str, String> {
    HashMap::from([
        (config::ISSUER, "https://swarog.example/accounts/oidc".to_string()),
        (config::CLIENT_ID, "lore-portal".to_string()),
        (config::CLIENT_SECRET, "portal-secret-value".to_string()),
        (config::REDIRECT_URI, "https://portal.example/callback".to_string()),
        (config::LORE_GRPC_URL, "https://lore.example:41337".to_string()),
        (config::CLONE_HOST, "lore.example".to_string()),
        (config::LISTEN_ADDR, "127.0.0.1:0".to_string()),
    ])
}

pub(crate) fn load(vars: &HashMap<&'static str, String>) -> Result<Config, ConfigError> {
    Config::from_lookup(|name| vars.get(name).cloned())
}

#[test]
fn a_complete_config_loads_with_secure_cookies_and_a_redacted_secret() {
    let config = load(&complete()).expect("complete config");
    assert!(config.cookie_secure);
    assert_eq!(config.listen, "127.0.0.1:0".parse().unwrap());
    let debug = format!("{config:?}");
    assert!(!debug.contains("portal-secret-value"), "{debug}");
    assert!(debug.contains("ClientSecret(<redacted>)"), "{debug}");
}

#[test]
fn each_missing_or_blank_required_variable_fails_naming_it() {
    // complete() holds exactly the required variables: the optional ones are left out.
    for name in complete().into_keys() {
        let mut vars = complete();
        vars.remove(name);
        assert_eq!(load(&vars).unwrap_err(), ConfigError::Missing(name));
        vars.insert(name, "  ".to_string());
        assert_eq!(load(&vars).unwrap_err(), ConfigError::Missing(name));
    }
}

#[test]
fn unusable_values_fail_naming_the_variable() {
    let cases = [
        (config::ISSUER, "not a url"),
        (config::REDIRECT_URI, "ftp://portal.example/callback"),
        (config::REDIRECT_URI, "https://portal.example/oidc/callback"),
        (config::LORE_GRPC_URL, "lore.example:41337"),
        (config::LISTEN_ADDR, "localhost"),
        (config::COOKIE_SECURE, "maybe"),
    ];
    for (name, value) in cases {
        let mut vars = complete();
        vars.insert(name, value.to_string());
        match load(&vars) {
            Err(ConfigError::Invalid { name: got, .. }) => assert_eq!(got, name, "{value}"),
            other => panic!("{name}={value}: {other:?}"),
        }
    }
}

#[test]
fn a_ca_file_needs_an_https_lore_url() {
    let mut vars = complete();
    vars.insert(config::LORE_GRPC_CA_FILE, "ca.pem".to_string());
    assert!(load(&vars).is_ok());
    vars.insert(config::LORE_GRPC_URL, "http://lore.example:41337".to_string());
    assert!(matches!(
        load(&vars),
        Err(ConfigError::Invalid { name: config::LORE_GRPC_CA_FILE, .. })
    ));
}

#[test]
fn the_cookie_secure_opt_out_takes_only_its_spellings() {
    for (value, secure) in [("0", false), ("false", false), ("OFF", false), ("1", true), ("on", true)] {
        let mut vars = complete();
        vars.insert(config::COOKIE_SECURE, value.to_string());
        assert_eq!(load(&vars).expect(value).cookie_secure, secure, "{value}");
    }
}

fn app() -> axum::Router {
    let config = load(&complete()).expect("complete config");
    router(Arc::new(Portal::new(config, Timeouts::DEFAULT).expect("portal")))
}

async fn get(path: &str) -> axum::response::Response {
    app().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap()
}

#[tokio::test]
async fn healthz_answers_200() {
    assert_eq!(get("/healthz").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn assets_are_served_with_their_content_type() {
    for (path, content_type) in [
        ("/assets/tokens.css", "text/css; charset=utf-8"),
        ("/assets/bundle.css", "text/css; charset=utf-8"),
        ("/assets/boot.js", "application/javascript; charset=utf-8"),
    ] {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], content_type, "{path}");
    }
}

#[test]
fn the_shell_escapes_what_it_renders() {
    let user = User::new("<b>aiko</b>.tanaka", "csrf\"token");
    let page = Views::new().unwrap().shell("<script>x</script>", Some(&user)).unwrap();
    assert!(page.contains("<title>Lore Portal: &lt;script&gt;x"), "{page}");
    assert!(!page.contains("<script>x</script>"));
    assert!(page.contains(r#"href="/assets/bundle.css""#));
    assert!(page.contains("&lt;b&gt;aiko&lt;&#x2f;b&gt;.tanaka"), "{page}");
    assert!(page.contains(r#"name="csrf" value="csrf&quot;token""#), "{page}");
    assert_eq!(User::new("aiko.tanaka", "").initials, "AT");
    assert_eq!(User::new("Name#1234", "").initials, "N");
}
