use super::*;
use crate::bridge::{config, CLIENT_ID_VAR, CLIENT_SECRET_VAR, GRPC_URL_VAR};
use crate::catalog::{resource_server, AUDIENCE_VAR, RESOURCE_TEMPLATE_VAR};

/// The bridge's config over `grpc`, with the CA file `ca` when one is given.
fn bridge_config(grpc: &str, ca: Option<&str>) -> BridgeConfig {
    let env = |name: &str| match name {
        AUDIENCE_VAR => Some("https://lore.example".into()),
        RESOURCE_TEMPLATE_VAR => Some("https://lore.example/repo/{id}".into()),
        GRPC_URL_VAR => Some(grpc.into()),
        CLIENT_ID_VAR => Some("lore-bridge".into()),
        CLIENT_SECRET_VAR => Some("secret".into()),
        CA_FILE_VAR => ca.map(Into::into),
        _ => None,
    };
    let server = resource_server(&env).expect("resource server");
    config(&env, server.as_ref()).expect(grpc).expect("a bridge")
}

#[test]
fn the_address_for_lores_crates_keeps_host_and_port_and_tls() {
    for (grpc, lore) in [
        ("http://127.0.0.1:41337", "lore://127.0.0.1:41337"),
        ("https://lore.example:443", "lores://lore.example:443"),
        ("http://[::1]:41337", "lore://[::1]:41337"),
    ] {
        let server = lore_server(&bridge_config(grpc, None)).expect(grpc);
        assert_eq!(server.url(), lore);
    }
}

#[test]
fn a_bridge_held_to_its_own_ca_is_not_opened_with_lores_crates() {
    let ca = rcgen::generate_simple_self_signed(vec!["lore.example".to_owned()]).expect("a certificate");
    let file = std::env::temp_dir().join(format!("lore-link-ca-{}.pem", std::process::id()));
    std::fs::write(&file, ca.cert.pem()).expect("write the CA");
    let config = bridge_config("https://lore.example", file.to_str());
    let _ = std::fs::remove_file(&file);
    let refused = lore_server(&config).expect_err("refused").to_string();
    assert!(refused.contains(CA_FILE_VAR), "{refused}");
}
