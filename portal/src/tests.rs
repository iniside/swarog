//! The portal skeleton: configuration, the router's health and asset routes, the shell as the
//! state page renders it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config::{self, Config, ConfigError};
use crate::pages::{self, StateKind};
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
        (
            config::LORE_RESOURCE_TEMPLATE,
            crate::fake_issuer::RESOURCE_TEMPLATE.to_string(),
        ),
        (config::CLONE_HOST, "lore.example".to_string()),
        (config::LISTEN_ADDR, "127.0.0.1:0".to_string()),
        (config::GATEWAY_URL, "https://swarog.example".to_string()),
        (config::API_KEY, "portal-api-key-value".to_string()),
    ])
}

/// A port of 127.0.0.1 that refuses every connection while the socket is held: bound and never listening, so no
/// other test can take it, as one could a port that was bound and freed.
pub(crate) fn refusing_port() -> (tokio::net::TcpSocket, SocketAddr) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = socket.local_addr().unwrap();
    (socket, addr)
}

#[tokio::test]
async fn a_refusing_port_is_held_and_refuses() {
    let (_held, addr) = refusing_port();
    assert!(
        std::net::TcpListener::bind(addr).is_err(),
        "another test could take {addr}"
    );
    assert!(tokio::net::TcpStream::connect(addr).await.is_err(), "{addr} accepts");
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
    assert!(!debug.contains("portal-api-key-value"), "{debug}");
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
        (config::LORE_RESOURCE_TEMPLATE, "https://swarog.example/lore/repo/"),
        (
            config::LORE_RESOURCE_TEMPLATE,
            "https://swarog.example/lore/{id}/repo/{id}",
        ),
        (config::LORE_RESOURCE_TEMPLATE, "ftp://swarog.example/lore/repo/{id}"),
        (config::LORE_RESOURCE_TEMPLATE, "swarog.example/lore/repo/{id}"),
        (config::LISTEN_ADDR, "localhost"),
        (config::COOKIE_SECURE, "maybe"),
        (config::GATEWAY_URL, "swarog.example"),
        (config::API_KEY, "two words"),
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
fn a_repository_resource_is_the_template_with_the_id_in_its_placeholder() {
    let config = load(&complete()).expect("complete config");
    let resource = config.repo_resource("0123456789abcdef0123456789abcdef");
    assert_eq!(
        resource,
        "https://swarog.example/lore/repo/0123456789abcdef0123456789abcdef"
    );
}

#[test]
fn a_ca_file_needs_an_https_lore_url() {
    let mut vars = complete();
    vars.insert(config::LORE_GRPC_CA_FILE, "ca.pem".to_string());
    assert!(load(&vars).is_ok());
    vars.insert(config::LORE_GRPC_URL, "http://lore.example:41337".to_string());
    assert!(matches!(
        load(&vars),
        Err(ConfigError::Invalid {
            name: config::LORE_GRPC_CA_FILE,
            ..
        })
    ));
}

#[test]
fn the_cookie_secure_opt_out_takes_only_its_spellings() {
    for (value, secure) in [
        ("0", false),
        ("false", false),
        ("OFF", false),
        ("1", true),
        ("on", true),
    ] {
        let mut vars = complete();
        vars.insert(config::COOKIE_SECURE, value.to_string());
        assert_eq!(load(&vars).expect(value).cookie_secure, secure, "{value}");
    }
}

fn app() -> axum::Router {
    let config = load(&complete()).expect("complete config");
    let app = router(Arc::new(Portal::new(config, Timeouts::DEFAULT).expect("portal")));
    app.layer(axum::extract::connect_info::MockConnectInfo(
        std::net::SocketAddr::from(([192, 0, 2, 1], 40000)),
    ))
}

async fn get(path: &str) -> axum::response::Response {
    app()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn every_response_carries_the_referrer_policy_and_the_content_security_policy() {
    // A page behind the session check without a session, a sign-in route, an asset, the health
    // route and a path no route serves.
    for path in [
        "/",
        "/r/0123456789abcdef0123456789abcdef",
        "/login",
        "/assets/boot.js",
        "/healthz",
        "/nope",
    ] {
        let response = get(path).await;
        let headers = response.headers();
        assert_eq!(
            headers.get(header::REFERRER_POLICY).map(|v| v.to_str().unwrap()),
            Some("same-origin"),
            "{path}"
        );
        let policy = headers
            .get(header::CONTENT_SECURITY_POLICY)
            .map(|v| v.to_str().unwrap())
            .unwrap_or_default();
        assert!(policy.contains("script-src 'self';"), "{path}: {policy}");
        assert!(
            policy.contains("frame-ancestors 'none'") && !policy.contains("form-action"),
            "{path}: {policy}"
        );
    }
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
        ("/assets/fonts.css", "text/css; charset=utf-8"),
        ("/assets/fonts/Inter-Regular.woff2", "font/woff2"),
        ("/assets/fonts/Inter-Medium.woff2", "font/woff2"),
        ("/assets/fonts/Inter-Bold.woff2", "font/woff2"),
    ] {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], content_type, "{path}");
    }
}

#[tokio::test]
async fn bundle_css_scrolls_tables_and_diffs_inside_their_box() {
    let response = get("/assets/bundle.css").await;
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let css = String::from_utf8(body.to_vec()).unwrap();
    assert!(css.contains(".panel-body.flush { padding: 0; overflow-x: auto; }"));
    assert!(css.contains("overflow-x: auto; container-type: inline-size;"));
}

#[test]
fn the_shell_escapes_what_it_renders() {
    let user = User::new("<b>aiko</b>.tanaka", "csrf\"token");
    // The state page's own model with a title no state page has, so the shell's title is escaped too.
    let model = minijinja::context! {
        title => "<script>x</script>", user => user, kind => "denied", heading => "h", detail => "d", retry => false,
    };
    let page = Views::new(Some("<i>prod</i>"))
        .unwrap()
        .render("state.html", &model)
        .unwrap();
    assert!(page.contains("<title>LoreHub: &lt;script&gt;x"), "{page}");
    assert!(!page.contains("<script>x</script>"));
    assert!(page.contains(r#"href="/assets/bundle.css""#));
    assert!(page.contains("&lt;b&gt;aiko&lt;&#x2f;b&gt;.tanaka"), "{page}");
    assert!(page.contains(r#"name="csrf" value="csrf&quot;token""#), "{page}");
    assert!(
        page.contains(r#"<div class="brand-sub">&lt;i&gt;prod&lt;&#x2f;i&gt;</div>"#),
        "{page}"
    );
    assert_eq!(User::new("aiko.tanaka", "").initials, "AT");
    assert_eq!(User::new("Name#1234", "").initials, "N");
}

#[test]
fn the_shell_sidebar_renders_one_or_two_lines_and_links_to_profile() {
    let views = Views::new(Some("prod")).unwrap();

    let plain = User::new("aiko.tanaka", "csrf-1");
    let plain_html = views
        .render(
            "state.html",
            &minijinja::context! { title => "Home", user => plain, kind => "denied", heading => "h", detail => "d", retry => false },
        )
        .unwrap();
    assert!(plain_html.contains(r#"<a class="me" href="/profile">"#), "{plain_html}");
    assert!(plain_html.contains("<div>aiko.tanaka</div>"), "{plain_html}");
    assert!(
        !plain_html.contains(r#"<div class="dim mono" style="font-size: 11px">"#),
        "{plain_html}"
    );
    assert!(
        plain_html.contains(r#"<a class="menu-item" role="menuitem" href="/profile">Profile and devices</a>"#),
        "{plain_html}"
    );

    let named = User::new("aiko.tanaka", "csrf-1").with_profile_name(Some("<b>Aiko</b> Tanaka".to_string()));
    let named_html = views
        .render(
            "state.html",
            &minijinja::context! { title => "Home", user => named, kind => "denied", heading => "h", detail => "d", retry => false },
        )
        .unwrap();
    assert!(named_html.contains(r#"<a class="me" href="/profile">"#), "{named_html}");
    assert!(
        named_html.contains("<div><b>&lt;b&gt;Aiko&lt;&#x2f;b&gt; Tanaka</b></div>"),
        "{named_html}"
    );
    assert!(
        named_html.contains(r#"<div class="dim mono" style="font-size: 11px">aiko.tanaka</div>"#),
        "{named_html}"
    );
}

#[test]
fn trusted_proxies_take_cidrs_and_ips_and_refuse_anything_else() {
    assert!(load(&complete()).unwrap().trusted_proxies.is_empty());
    let mut vars = complete();
    vars.insert(
        config::TRUSTED_PROXIES,
        " 10.0.0.0/8, ,192.0.2.7, fd00::/8 ".to_string(),
    );
    let trusted: Vec<String> = load(&vars)
        .unwrap()
        .trusted_proxies
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(trusted, ["10.0.0.0/8", "192.0.2.7/32", "fd00::/8"]);
    for malformed in ["10.0.0.0/33", "proxy.example", "10.0.0.0/8;192.0.2.7"] {
        vars.insert(config::TRUSTED_PROXIES, malformed.to_string());
        match load(&vars) {
            Err(ConfigError::Invalid { name, .. }) => assert_eq!(name, config::TRUSTED_PROXIES, "{malformed}"),
            other => panic!("{malformed}: {other:?}"),
        }
    }
}

#[test]
fn the_anonymous_client_takes_both_variables_or_neither() {
    assert!(load(&complete()).unwrap().public_client.is_none());
    let mut vars = complete();
    vars.insert(config::PUBLIC_CLIENT_ID, "lore-anonymous".to_string());
    assert_eq!(
        load(&vars).unwrap_err(),
        ConfigError::Missing(config::PUBLIC_CLIENT_SECRET)
    );
    vars.insert(config::PUBLIC_CLIENT_SECRET, "anonymous-secret".to_string());
    let client = load(&vars).unwrap().public_client.unwrap();
    assert_eq!(
        (client.id.as_str(), client.secret.expose()),
        ("lore-anonymous", "anonymous-secret")
    );
    assert!(!format!("{client:?}").contains("anonymous-secret"));
    vars.insert(config::PUBLIC_CLIENT_ID, "  ".to_string());
    assert_eq!(load(&vars).unwrap_err(), ConfigError::Missing(config::PUBLIC_CLIENT_ID));
}

#[test]
fn the_deployment_name_is_optional_and_blank_is_unset() {
    assert_eq!(load(&complete()).unwrap().deployment_name, None);
    let mut vars = complete();
    vars.insert(config::DEPLOYMENT_NAME, "   ".to_string());
    assert_eq!(load(&vars).unwrap().deployment_name, None);
    vars.insert(config::DEPLOYMENT_NAME, " emberline-prod ".to_string());
    assert_eq!(load(&vars).unwrap().deployment_name.as_deref(), Some("emberline-prod"));
}

#[tokio::test]
async fn the_sign_in_page_and_the_shell_name_the_deployment_or_show_a_dash() {
    let mut vars = complete();
    vars.insert(config::DEPLOYMENT_NAME, "emberline-prod".to_string());
    let named = Portal::new(load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    let unnamed = Portal::new(load(&complete()).unwrap(), Timeouts::DEFAULT).unwrap();
    for (portal, shown, h1) in [(named, "emberline-prod", "emberline-prod"), (unnamed, "—", "Lore")] {
        let sign_in = portal.views.sign_in(&portal.config, None, None, "/").unwrap();
        assert!(
            sign_in.contains(&format!(r#"font-size: 11px">{shown}</div>"#)),
            "{sign_in}"
        );
        assert!(
            sign_in.contains(&format!(r#"margin: 0 0 6px">Sign in to {h1}</h1>"#)),
            "{sign_in}"
        );
        let intro =
            "Browse repositories, review merge requests and see your locks. You sign in with your Swarog account.";
        assert!(sign_in.contains(intro), "{sign_in}");
        assert!(
            !sign_in.contains("Browse the repositories you may read."),
            "the old intro is gone: {sign_in}"
        );
        let state = pages::state(Some(User::new("aiko.tanaka", "")), StateKind::NotFound);
        let shell = portal.views.render("state.html", &state).unwrap();
        assert!(
            shell.contains(&format!(r#"<div class="brand-sub">{shown}</div>"#)),
            "{shell}"
        );
    }
}

/// A router that answers `/page` with a page whose template does not exist and `/both` with a failed render whose
/// error page does not render either, behind the request id middleware.
fn unrendered() -> axum::Router {
    let portal = Arc::new(Portal::new(load(&complete()).unwrap(), Timeouts::DEFAULT).unwrap());
    let both = portal.clone();
    axum::Router::new()
        .route(
            "/page",
            axum::routing::get(move || async move { crate::browse_pages::page(&portal, "no-such-page.html", &()) }),
        )
        .route(
            "/both",
            axum::routing::get(
                move || async move { crate::browse_pages::render_failed(&both.views, "no-such-state.html") },
            ),
        )
        .layer(axum::middleware::from_fn(crate::request_id::tag))
}

async fn answer(app: &axum::Router, path: &str) -> (StatusCode, String, String) {
    let response = app
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let id = response.headers()[crate::request_id::REQUEST_ID]
        .to_str()
        .unwrap()
        .to_string();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, id, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn a_page_that_does_not_render_is_the_failed_state_page_naming_its_status_and_request_id() {
    let (status, id, body) = answer(&unrendered(), "/page").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("Could not load this page"), "{body}");
    assert!(
        body.contains(r#"The request failed with <span class="mono">500</span>."#),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#"Request id <span class="mono">req:{id}</span>."#)),
        "{body}"
    );
}

#[tokio::test]
async fn an_error_page_that_does_not_render_either_is_plain_text_still_naming_the_request_id() {
    let (status, id, body) = answer(&unrendered(), "/both").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        format!("This page could not be shown. The request failed with 500. Request id req:{id}.")
    );
}
