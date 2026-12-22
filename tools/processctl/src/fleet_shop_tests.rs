use std::collections::BTreeMap;

use accountsapi::DEV_GAME_CLIENT_ID;

use crate::fleet_env::SHIPPING_SHOP_BASE_URL_ENV;
use crate::fleet_shop::{DEV_SHOP_SESSION_ENV, PROOF_SHOP_ORIGIN, PROOF_SHOP_SESSION_ENV};
use crate::fleet_tests::{ambient, inputs};
use crate::{game_backend_fleet_with_environment, game_backend_monolith, EnvironmentSnapshot, FleetFlavor};

const VERIFICATION_MAILS: &str = "ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR";

fn shop_env(env: &BTreeMap<String, String>) -> BTreeMap<&str, &str> {
    env.iter()
        .filter(|(key, _)| key.starts_with("ACCOUNTS_SHOP_"))
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

/// A shell that sets every shop session key.
fn shell() -> EnvironmentSnapshot {
    let [id, origins, base_url] = DEV_SHOP_SESSION_ENV.map(|(key, _)| key);
    ambient(&[id, origins, base_url, VERIFICATION_MAILS])
}

/// A local monolith serves the shop's session routes for the client the dev seed makes, and a shell may
/// override each setting in both topologies.
#[test]
fn shop_session_env_is_a_development_default_a_shell_may_override() {
    let dev = game_backend_monolith(
        &inputs(),
        FleetFlavor::Development,
        &EnvironmentSnapshot::from_values([]),
    );
    assert_eq!(shop_env(&dev.env), BTreeMap::from(DEV_SHOP_SESSION_ENV));
    assert_eq!(shop_env(&dev.env)["ACCOUNTS_SHOP_CLIENT_ID"], DEV_GAME_CLIENT_ID);
    assert_eq!(dev.env.get("ACCOUNTS_DEV_SEED").map(String::as_str), Some("1"));

    let shell = shell();
    let monolith = game_backend_monolith(&inputs(), FleetFlavor::Development, &shell);
    let split = game_backend_fleet_with_environment(&inputs(), FleetFlavor::Development, &shell);
    let overridden: BTreeMap<&str, &str> = DEV_SHOP_SESSION_ENV
        .iter()
        .map(|(key, _)| *key)
        .chain([VERIFICATION_MAILS])
        .map(|key| (key, shell.value(key).unwrap()))
        .collect();
    assert_eq!(shop_env(&monolith.env), overridden);
    assert_eq!(shop_env(&split.service("accounts-svc").unwrap().env), overridden);
}

/// The split `Proof` accounts-svc holds exactly the settings splitproof's `[SU*]` checks rely on, and
/// the `Proof` monolith none, whatever the operator's shell holds.
#[test]
fn proof_pins_the_shop_session_env_in_the_split_and_clears_it_in_the_monolith() {
    for environment in [EnvironmentSnapshot::from_values([]), shell()] {
        let split = game_backend_fleet_with_environment(&inputs(), FleetFlavor::Proof, &environment);
        for svc in split.services() {
            let want = match svc.name {
                "accounts-svc" => BTreeMap::from(PROOF_SHOP_SESSION_ENV),
                _ => BTreeMap::new(),
            };
            assert_eq!(shop_env(&svc.env), want, "{}", svc.name);
        }
        let monolith = game_backend_monolith(&inputs(), FleetFlavor::Proof, &environment);
        assert_eq!(shop_env(&monolith.env), BTreeMap::new());
    }
    let proof = BTreeMap::from(PROOF_SHOP_SESSION_ENV);
    assert_eq!(proof["ACCOUNTS_SHOP_CLIENT_ID"], DEV_GAME_CLIENT_ID);
    // accounts refuses to start on a base URL outside the listed origins.
    assert!(proof["ACCOUNTS_SHOP_BASE_URL"].starts_with(&format!("{PROOF_SHOP_ORIGIN}/")));
}

/// Order mail is off unless the operator's shell turns it on, in the monolith and in shipping-svc alone, and
/// a `Proof` fleet ignores the shell.
#[test]
fn the_order_mail_setting_reaches_the_monolith_and_shipping_only() {
    const KEY: &str = SHIPPING_SHOP_BASE_URL_ENV;
    let shell = ambient(&[KEY]);
    let set = shell.value(KEY);
    assert!(set.is_some());
    for (flavor, environment, want) in [
        (FleetFlavor::Development, EnvironmentSnapshot::from_values([]), None),
        (FleetFlavor::Development, shell.clone(), set),
        (FleetFlavor::Proof, shell.clone(), None),
    ] {
        let monolith = game_backend_monolith(&inputs(), flavor, &environment);
        assert_eq!(monolith.env.get(KEY).map(String::as_str), want, "{flavor:?} monolith");
        let split = game_backend_fleet_with_environment(&inputs(), flavor, &environment);
        for svc in split.services() {
            let want = want.filter(|_| svc.name == "shipping-svc");
            assert_eq!(svc.env.get(KEY).map(String::as_str), want, "{flavor:?} {}", svc.name);
        }
    }
}
