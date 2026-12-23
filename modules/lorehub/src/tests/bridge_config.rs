//! The bridge config: each variable's own refusal, each refused combination, and what a valid
//! config holds; and `init` wiring it.

use super::*;
use crate::bridge::{
    config, config_trusting, health_target, health_target_trusting, BridgeConfig, Secret, SystemTrust, CA_FILE_VAR,
    CLIENT_ID_VAR, CLIENT_SECRET_VAR, DEFAULT_SWEEP, GRPC_URL_VAR, HTTP_URL_VAR, SWEEP_SECS_VAR,
};
use accountsapi::{ServiceToken, ServiceTokens};

pub(super) const AUDIENCE: &str = "https://lore.example.com";
pub(super) const SECRET: &str = "s3cret-value";

/// A file under the temp directory, removed on drop.
pub(super) struct TempFile(pub(super) std::path::PathBuf);

impl TempFile {
    pub(super) fn new(name: &str, contents: &[u8]) -> TempFile {
        let path = std::env::temp_dir().join(format!("lore-bridge-{}-{name}", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        TempFile(path)
    }

    pub(super) fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The variables of a complete bridge over `url`, with lorehub's resource server.
pub(super) fn bridge_vars(url: &str) -> Vec<(&'static str, String)> {
    vec![
        (AUDIENCE_VAR, AUDIENCE.into()),
        (RESOURCE_TEMPLATE_VAR, format!("{AUDIENCE}/repo/{{id}}")),
        (GRPC_URL_VAR, url.into()),
        (CLIENT_ID_VAR, "lore-bridge".into()),
        (CLIENT_SECRET_VAR, SECRET.into()),
    ]
}

/// The bridge config `init` reads from `vars`: the resource server first, then the bridge.
pub(super) fn config_of(vars: &[(&str, String)]) -> anyhow::Result<Option<BridgeConfig>> {
    let pairs: Vec<(&str, &str)> = vars.iter().map(|(var, value)| (*var, value.as_str())).collect();
    let env = env(&pairs);
    let server = catalog::resource_server(&*env)?;
    config(&*env, server.as_ref())
}

/// [`config_of`] with `system` standing in for the OS trust store.
pub(super) fn config_trusting_of(
    vars: &[(&str, String)],
    system: &SystemTrust,
) -> anyhow::Result<Option<BridgeConfig>> {
    let pairs: Vec<(&str, &str)> = vars.iter().map(|(var, value)| (*var, value.as_str())).collect();
    let env = env(&pairs);
    let server = catalog::resource_server(&*env)?;
    config_trusting(&*env, server.as_ref(), system)
}

fn with(vars: &[(&'static str, String)], var: &'static str, value: &str) -> Vec<(&'static str, String)> {
    let mut vars: Vec<_> = vars.iter().filter(|(name, _)| *name != var).cloned().collect();
    vars.push((var, value.into()));
    vars
}

fn without(vars: &[(&'static str, String)], var: &str) -> Vec<(&'static str, String)> {
    vars.iter().filter(|(name, _)| *name != var).cloned().collect()
}

#[track_caller]
fn refused(vars: &[(&str, String)], expect: &str) {
    let e = config_of(vars).expect_err("the config must be refused");
    let shown = format!("{e:#}");
    assert!(shown.contains(expect), "{shown:?} does not name {expect:?}");
    assert!(!shown.contains(SECRET), "the refusal shows the secret: {shown:?}");
}

#[test]
fn no_bridge_variable_is_no_bridge() {
    assert!(config_of(&[]).unwrap().is_none());
    assert!(config_of(&[
        (AUDIENCE_VAR, AUDIENCE.into()),
        (RESOURCE_TEMPLATE_VAR, format!("{AUDIENCE}/{{id}}"))
    ])
    .unwrap()
    .is_none());
}

#[test]
fn a_complete_http_bridge_takes_the_audience_and_the_default_sweep() {
    let config = config_of(&bridge_vars("http://lore.internal:41337")).unwrap().unwrap();
    assert_eq!(config.url.to_string(), "http://lore.internal:41337/");
    assert!(config.tls.is_none());
    assert_eq!(config.client_id, "lore-bridge");
    assert_eq!(config.client_secret.expose(), SECRET);
    assert_eq!(config.audience, AUDIENCE);
    assert_eq!(config.sweep, DEFAULT_SWEEP);
    let config = config_of(&with(&bridge_vars("http://lore.internal"), SWEEP_SECS_VAR, "5"))
        .unwrap()
        .unwrap();
    assert_eq!(config.url.port_u16(), Some(80));
    assert_eq!(config.sweep, Duration::from_secs(5));
}

#[test]
fn https_takes_tls_with_or_without_a_ca_file() {
    let config = config_of(&bridge_vars("https://lore.example.com")).unwrap().unwrap();
    assert_eq!(config.url.port_u16(), Some(443));
    let tls = config.tls.expect("https takes TLS from the OS trust store");
    assert_eq!(tls.config.alpn_protocols, vec![b"h2".to_vec()]);
    let ca = test_ca("config");
    let file = TempFile::new("config-ca.pem", ca.cert.pem().as_bytes());
    let vars = with(&bridge_vars("https://127.0.0.1:41337"), CA_FILE_VAR, file.path());
    assert!(config_of(&vars).unwrap().unwrap().tls.is_some());
}

#[test]
fn the_secret_never_shows_in_debug() {
    let config = config_of(&bridge_vars("http://lore.internal:41337")).unwrap().unwrap();
    let shown = format!("{config:?}");
    assert!(!shown.contains(SECRET), "{shown}");
    assert_eq!(format!("{:?}", Secret::new(SECRET.into())), "<redacted>");
}

#[test]
fn each_malformed_value_is_refused_before_the_combination() {
    // Each alone, with no LORE_AUDIENCE: its own refusal wins over the missing audience.
    let cases: &[(&str, &str, &str)] = &[
        (
            GRPC_URL_VAR,
            "ftp://lore.internal",
            "invalid LORE_GRPC_URL: the scheme must be http or https",
        ),
        (GRPC_URL_VAR, "lore.internal:41337", "invalid LORE_GRPC_URL"),
        (
            GRPC_URL_VAR,
            "http://lore.internal/grpc",
            "invalid LORE_GRPC_URL: a path or query is not allowed",
        ),
        (
            GRPC_URL_VAR,
            "http://user:pw@lore.internal",
            "invalid LORE_GRPC_URL: credentials in the URL are not allowed",
        ),
        (CLIENT_ID_VAR, "   ", "invalid LOREHUB_BRIDGE_CLIENT_ID: blank"),
        (
            CLIENT_ID_VAR,
            " lore-bridge",
            "invalid LOREHUB_BRIDGE_CLIENT_ID: surrounding whitespace",
        ),
        (CLIENT_SECRET_VAR, "   ", "invalid LOREHUB_BRIDGE_CLIENT_SECRET: blank"),
        (
            CLIENT_SECRET_VAR,
            "s3cret-value\n",
            "invalid LOREHUB_BRIDGE_CLIENT_SECRET: surrounding whitespace",
        ),
        (CA_FILE_VAR, "   ", "invalid LORE_GRPC_CA_FILE: blank"),
        (
            CA_FILE_VAR,
            "no/such/lore-ca.pem",
            "invalid LORE_GRPC_CA_FILE: cannot read",
        ),
        (SWEEP_SECS_VAR, "0", "invalid LOREHUB_BRIDGE_SWEEP_SECS"),
        (SWEEP_SECS_VAR, "sixty", "invalid LOREHUB_BRIDGE_SWEEP_SECS"),
        (SWEEP_SECS_VAR, "86401", "invalid LOREHUB_BRIDGE_SWEEP_SECS"),
    ];
    for (var, value, expect) in cases {
        refused(&[(var, value.to_string())], expect);
    }
    refused(
        &[(CLIENT_ID_VAR, "c".repeat(accountsapi::MAX_CLIENT_ID_BYTES + 1))],
        "invalid LOREHUB_BRIDGE_CLIENT_ID: over",
    );
    refused(
        &[(CLIENT_SECRET_VAR, "s".repeat(accountsapi::MAX_CLIENT_SECRET_BYTES + 1))],
        "invalid LOREHUB_BRIDGE_CLIENT_SECRET: over",
    );
}

#[test]
fn a_ca_file_that_holds_no_certificate_is_refused() {
    let file = TempFile::new("garbage-ca.pem", b"this is no certificate\n");
    refused(&[(CA_FILE_VAR, file.path().into())], "holds no PEM certificate");
    let file = TempFile::new(
        "broken-ca.pem",
        b"-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
    );
    refused(&[(CA_FILE_VAR, file.path().into())], "invalid LORE_GRPC_CA_FILE");
}

#[test]
fn a_bridge_without_lore_audience_is_refused() {
    for var in [GRPC_URL_VAR, CLIENT_ID_VAR, CLIENT_SECRET_VAR] {
        let vars = without(
            &without(&bridge_vars("http://lore.internal:41337"), AUDIENCE_VAR),
            RESOURCE_TEMPLATE_VAR,
        );
        let only: Vec<_> = vars.into_iter().filter(|(name, _)| *name == var).collect();
        refused(&only, &format!("{var} is set but LORE_AUDIENCE is not"));
    }
    let vars = without(
        &without(&bridge_vars("http://lore.internal:41337"), AUDIENCE_VAR),
        RESOURCE_TEMPLATE_VAR,
    );
    refused(&vars, "is set but LORE_AUDIENCE is not");
}

#[test]
fn a_partial_bridge_is_refused() {
    for var in [GRPC_URL_VAR, CLIENT_ID_VAR, CLIENT_SECRET_VAR] {
        refused(
            &without(&bridge_vars("http://lore.internal:41337"), var),
            &format!("are set together or not at all: {var} not set"),
        );
    }
}

#[test]
fn a_ca_file_or_sweep_without_a_bridge_is_refused() {
    let ca = test_ca("alone");
    let file = TempFile::new("alone-ca.pem", ca.cert.pem().as_bytes());
    refused(
        &[(CA_FILE_VAR, file.path().into())],
        "LORE_GRPC_CA_FILE is set but the lorehub bridge is not",
    );
    refused(
        &[(SWEEP_SECS_VAR, "60".into())],
        "LOREHUB_BRIDGE_SWEEP_SECS is set but the lorehub bridge is not",
    );
}

#[test]
fn a_ca_file_with_an_http_url_is_refused() {
    let ca = test_ca("http");
    let file = TempFile::new("http-ca.pem", ca.cert.pem().as_bytes());
    refused(
        &with(&bridge_vars("http://lore.internal:41337"), CA_FILE_VAR, file.path()),
        "LORE_GRPC_CA_FILE is set but LORE_GRPC_URL is http://",
    );
}

/// The health target `init` reads from `vars`.
fn health_of(vars: &[(&str, &str)]) -> anyhow::Result<Option<crate::bridge::HealthTarget>> {
    health_target(&*env(vars))
}

#[test]
fn the_health_target_needs_no_bridge_and_refuses_a_malformed_url() {
    assert!(health_of(&[]).unwrap().is_none(), "unset is no health check");
    let target = health_of(&[(HTTP_URL_VAR, "http://lore.internal")])
        .unwrap()
        .expect("set without the bridge");
    assert_eq!(target.url, "http://lore.internal:80");
    assert!(target.tls.is_none());
    for (value, expect) in [
        (
            "ftp://lore.internal",
            "invalid LORE_HTTP_URL: the scheme must be http or https",
        ),
        (
            "http://lore.internal/health_check",
            "invalid LORE_HTTP_URL: a path or query is not allowed",
        ),
        (
            "http://user:pw@lore.internal",
            "invalid LORE_HTTP_URL: credentials in the URL are not allowed",
        ),
    ] {
        let e = health_of(&[(HTTP_URL_VAR, value)])
            .err()
            .unwrap_or_else(|| panic!("{value} is refused"));
        assert!(e.to_string().contains(expect), "{value}: {e}");
    }
}

#[test]
fn an_https_health_target_speaks_http1_and_trusts_the_bridge_ca() {
    let refuse_system: &SystemTrust = &|_| panic!("a pinned CA never asks the system trust store");
    let ca = test_ca("health");
    let file = TempFile::new("health-ca.pem", ca.cert.pem().as_bytes());
    let pairs = [(HTTP_URL_VAR, "https://lore.internal"), (CA_FILE_VAR, file.path())];
    let target = health_target_trusting(&*env(&pairs), refuse_system).unwrap().unwrap();
    assert_eq!(target.url.port_u16(), Some(443));
    let tls = target.tls.expect("https takes TLS");
    assert_eq!(
        tls.config.alpn_protocols,
        vec![b"http/1.1".to_vec()],
        "the health listener is HTTP/1.1, not gRPC's h2"
    );
}

#[tokio::test]
async fn init_fails_on_a_malformed_lore_http_url() {
    let e = try_wired(Arc::new(Silent), env(&[(HTTP_URL_VAR, "lore.internal")]))
        .err()
        .expect("init refuses it");
    assert!(format!("{e:#}").contains("invalid LORE_HTTP_URL"), "{e:#}");
}

/// A `ServiceTokens` `init` resolves; nothing calls it here.
struct NoMint;

#[async_trait]
impl ServiceTokens for NoMint {
    async fn mint_service_token(&self, _: String, _: String, _: String) -> Result<ServiceToken, Error> {
        unreachable!("init mints nothing")
    }
}

#[tokio::test]
async fn init_fails_on_a_refused_bridge_and_wires_a_valid_one() {
    let pairs = |vars: &[(&'static str, String)]| -> Env {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(var, value)| (var.to_string(), value.into()))
            .collect();
        Box::new(move |var| vars.get(var).cloned())
    };
    let (ctx, _) = try_wired(Arc::new(Silent), pairs(&[])).unwrap();
    assert!(
        ready_checks(&ctx, crate::leader::READY_CHECK).is_empty(),
        "no bridge, no lorehub-bridge check"
    );
    let e = try_wired(
        Arc::new(Silent),
        pairs(&[(GRPC_URL_VAR, "http://lore.internal:41337".into())]),
    )
    .err()
    .expect("a bridge without LORE_AUDIENCE fails init");
    assert!(
        format!("{e:#}").contains("LORE_GRPC_URL is set but LORE_AUDIENCE is not"),
        "{e:#}"
    );

    let ctx = Context::with_db_and_transport(lazy_pool(), asyncevents::testing::transport(lazy_pool()).handle());
    let registry = ctx.registry();
    registry.provide::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY, Arc::new(Silent));
    registry.provide::<dyn AuthzWrite>(authzapi::authz_write_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn TokenVerifier>(accountsapi::token_verifier_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn accountsapi::Agents>(accountsapi::agents_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn ServiceTokens>(accountsapi::service_tokens_rpc::REGISTRY_KEY, Arc::new(NoMint));
    let module = Lorehub::with_env(pairs(&bridge_vars("http://lore.internal:41337")));
    module.register(&ctx).unwrap();
    module.init(&ctx).unwrap();
    let bridge = &module.bridge.get().expect("init keeps the bridge").session.bridge;
    assert_eq!(bridge.config.audience, AUDIENCE);
    assert_eq!(Arc::strong_count(&bridge.tokens), 1);
    assert_eq!(
        Arc::strong_count(bridge),
        5,
        "the bridge's session, the admin provider, Revisions, Merges and the user ops share it"
    );
    assert_eq!(
        ready_checks(&ctx, crate::leader::READY_CHECK).len(),
        1,
        "a configured bridge contributes lorehub-bridge"
    );
    let streams = super::admin::provider(&ctx)
        .panel(super::admin::server_query(crate::admin::SERVER_STREAMS))
        .await
        .expect("the provider knows the bridge's lead");
    let controlplane::Primitive::Empty { title, .. } = &streams.primitive else {
        panic!("{streams:?}")
    };
    assert_eq!(
        title,
        crate::admin::NOT_LEADER,
        "a bridge that never led shows no streams"
    );
}

/// A test CA and its key, minted by rcgen.
pub(super) struct TestCa {
    pub(super) cert: rcgen::Certificate,
    pub(super) key: rcgen::KeyPair,
}

pub(super) fn test_ca(name: &str) -> TestCa {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, format!("lorehub bridge test CA {name}"));
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::CrlSign];
    let cert = params.self_signed(&key).unwrap();
    TestCa { cert, key }
}
