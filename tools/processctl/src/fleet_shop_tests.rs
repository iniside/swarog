use std::collections::BTreeMap;

use accountsapi::DEV_GAME_CLIENT_ID;

use crate::fleet_env::{
    COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV, COMPANIES_INVITATION_MAILS_PER_HOUR_ENV, COMPANIES_SHOP_BASE_URL_ENV,
    GIFTCARDS_SHOP_BASE_URL_ENV, PAYMENTS_SECRETS_KEK_ENV, PROOF_PAYMENTS_SECRETS_KEK, SHIPPING_CARRIER_PROVIDER_ENV,
    SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV, SHIPPING_RETURN_DAYS_ENV, SHIPPING_SHOP_BASE_URL_ENV,
    SHIPPING_SHOP_MAILS_PER_HOUR_ENV, STORE_SMALLEST_PAYABLE_ENV, SUBSCRIPTIONS_MAILS_PER_HOUR_ENV,
    SUBSCRIPTIONS_SHOP_BASE_URL_ENV, WISHES_ALERT_DAYS_ENV, WISHES_ALERT_MAILS_ENV, WISHES_ALERT_MAILS_PER_HOUR_ENV,
    WISHES_ALERT_READ_SECONDS_ENV, WISHES_SHOP_BASE_URL_ENV,
};
use crate::fleet_shop::{
    DEV_ALERTS_ENV, DEV_GIFTCARDS_ENV, DEV_INVITATIONS_ENV, DEV_ORDER_MAIL_ENV, DEV_SHOP_SESSION_ENV,
    DEV_SUBSCRIPTIONS_ENV, POINTS_PROVIDER_ENV, PROOF_ALERTS_ENV, PROOF_GIFTCARDS_ENV, PROOF_INVITATIONS_ENV,
    PROOF_ORDER_MAIL_ENV, PROOF_SHOP_ORIGIN, PROOF_SHOP_SESSION_ENV, PROOF_SUBSCRIPTIONS_ENV,
};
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

fn order_mail_env(env: &BTreeMap<String, String>) -> BTreeMap<&str, &str> {
    env.iter()
        .filter(|(key, _)| key.starts_with("SHIPPING_SHOP_"))
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

/// Order mail is on in a local monolith, whose shop its links lead to, and in the shipping-svc of the split
/// `Proof` fleet. A shell reaches the development fleets only, and there only the process that hosts shipping.
#[test]
fn the_order_mail_settings_reach_only_the_process_that_hosts_shipping() {
    let shell = ambient(&[SHIPPING_SHOP_BASE_URL_ENV, SHIPPING_SHOP_MAILS_PER_HOUR_ENV]);
    let set: BTreeMap<&str, &str> = [SHIPPING_SHOP_BASE_URL_ENV, SHIPPING_SHOP_MAILS_PER_HOUR_ENV]
        .map(|key| (key, shell.value(key).unwrap()))
        .into();
    let dev = BTreeMap::from([DEV_ORDER_MAIL_ENV]);
    let proof = BTreeMap::from([PROOF_ORDER_MAIL_ENV]);
    let none = EnvironmentSnapshot::from_values([]);
    for (flavor, environment, monolith, split) in [
        (FleetFlavor::Development, &none, dev, BTreeMap::new()),
        (FleetFlavor::Development, &shell, set.clone(), set),
        (FleetFlavor::Proof, &none, BTreeMap::new(), proof.clone()),
        (FleetFlavor::Proof, &shell, BTreeMap::new(), proof),
    ] {
        let spec = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(order_mail_env(&spec.env), monolith, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let want = if svc.name == "shipping-svc" {
                split.clone()
            } else {
                BTreeMap::new()
            };
            assert_eq!(order_mail_env(&svc.env), want, "{flavor:?} {}", svc.name);
        }
    }
    let sessions = BTreeMap::from(DEV_SHOP_SESSION_ENV);
    assert_eq!(
        DEV_ORDER_MAIL_ENV.1, sessions["ACCOUNTS_SHOP_BASE_URL"],
        "both mails link to one shop"
    );
}

/// store-svc knows where `companies`, `payments` and `giftcards` answer and waits for none of them, and so does giftcards-svc for
/// `accounts` and `payments`.
#[test]
fn store_reaches_its_optional_peers_without_waiting_for_them() {
    for flavor in [FleetFlavor::Development, FleetFlavor::Proof] {
        let fleet = game_backend_fleet_with_environment(&inputs(), flavor, &EnvironmentSnapshot::from_values([]));
        let store = fleet.service("store-svc").unwrap();
        for (peer, address) in [
            ("companies-svc", "COMPANIES_EDGE_ADDR"),
            ("payments-svc", "PAYMENTS_EDGE_ADDR"),
            ("giftcards-svc", "GIFTCARDS_EDGE_ADDR"),
        ] {
            let port = fleet.service(peer).unwrap().edge_port.unwrap();
            assert_eq!(store.env.get(address), Some(&format!("127.0.0.1:{port}")), "{flavor:?}");
        }
        assert!(store.dependencies.is_empty(), "{flavor:?}");
        let giftcards = fleet.service("giftcards-svc").unwrap();
        for (peer, address) in [
            ("accounts-svc", "ACCOUNTS_EDGE_ADDR"),
            ("payments-svc", "PAYMENTS_EDGE_ADDR"),
        ] {
            let port = fleet.service(peer).unwrap().edge_port.unwrap();
            let address = giftcards.env.get(address);
            assert_eq!(address, Some(&format!("127.0.0.1:{port}")), "{flavor:?}");
        }
        assert!(giftcards.dependencies.is_empty(), "{flavor:?}");
    }
}

/// Alerts can be asked for and gift cards mailed in a local monolith and in the wishes-svc and giftcards-svc of the split
/// `Proof` fleet. A shell reaches the development fleets only, and there only the process that hosts the module.
#[test]
fn the_shop_address_of_alerts_and_gift_cards_reaches_only_the_process_that_hosts_them() {
    assert_eq!(
        (DEV_ALERTS_ENV.0, DEV_GIFTCARDS_ENV.0),
        (WISHES_SHOP_BASE_URL_ENV, GIFTCARDS_SHOP_BASE_URL_ENV)
    );
    shop_address_reaches_only("wishes-svc", DEV_ALERTS_ENV, PROOF_ALERTS_ENV);
    shop_address_reaches_only("giftcards-svc", DEV_GIFTCARDS_ENV, PROOF_GIFTCARDS_ENV);
}

fn shop_address_reaches_only(host: &str, dev: (&'static str, &str), proof: (&str, &str)) {
    let key = dev.0;
    let shell = ambient(&[key]);
    let set = shell.value(key);
    let none = EnvironmentSnapshot::from_values([]);
    let (dev, proof) = (Some(dev.1), Some(proof.1));
    for (flavor, environment, monolith, split) in [
        (FleetFlavor::Development, &none, dev, None),
        (FleetFlavor::Development, &shell, set, set),
        (FleetFlavor::Proof, &none, None, proof),
        (FleetFlavor::Proof, &shell, None, proof),
    ] {
        let address = |env: &BTreeMap<String, String>| env.get(key).cloned();
        let spec = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(address(&spec.env).as_deref(), monolith, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let want = split.filter(|_| svc.name == host);
            assert_eq!(address(&svc.env).as_deref(), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// The mails about subscriptions have an address in a local monolith and in the subscriptions-svc of the split `Proof`
/// fleet, which keeps the addresses of its peers. A shell reaches the development fleets only, and there only the process
/// that hosts subscriptions.
#[test]
fn the_mail_settings_of_subscriptions_reach_only_the_process_that_hosts_them() {
    let keys = [SUBSCRIPTIONS_SHOP_BASE_URL_ENV, SUBSCRIPTIONS_MAILS_PER_HOUR_ENV];
    let shell = ambient(&keys);
    let set = keys.map(|key| shell.value(key).map(str::to_owned));
    let none = EnvironmentSnapshot::from_values([]);
    let only = |address: &str| [Some(address.to_owned()), None];
    let (dev, proof) = (only(DEV_SUBSCRIPTIONS_ENV.1), only(PROOF_SUBSCRIPTIONS_ENV.1));
    for (flavor, environment, monolith, split) in [
        (FleetFlavor::Development, &none, dev, [None, None]),
        (FleetFlavor::Development, &shell, set.clone(), set),
        (FleetFlavor::Proof, &none, [None, None], proof.clone()),
        (FleetFlavor::Proof, &shell, [None, None], proof),
    ] {
        let of = |env: &BTreeMap<String, String>| keys.map(|key| env.get(key).cloned());
        let spec = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(of(&spec.env), monolith, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let hosts = svc.name == "subscriptions-svc";
            let want = if hosts { split.clone() } else { [None, None] };
            assert_eq!(of(&svc.env), want, "{flavor:?} {}", svc.name);
            assert!(!hosts || svc.env.contains_key("STORE_EDGE_ADDR"), "{flavor:?}");
        }
    }
}

/// Invitations can be made, and mails about requests for approval go out, in a local monolith and in the companies-svc of the split `Proof` fleet. A shell reaches
/// the development fleets only, and there only the process that hosts companies.
#[test]
fn the_invitation_settings_reach_only_the_process_that_hosts_companies() {
    let keys = [
        COMPANIES_SHOP_BASE_URL_ENV,
        COMPANIES_INVITATION_MAILS_PER_HOUR_ENV,
        COMPANIES_APPROVAL_MAILS_PER_HOUR_ENV,
    ];
    let shell = ambient(&keys);
    let set = keys.map(|key| shell.value(key).map(str::to_owned));
    let none = EnvironmentSnapshot::from_values([]);
    let only = |address: &str| [Some(address.to_owned()), None, None];
    let (dev, proof) = (only(DEV_INVITATIONS_ENV.1), only(PROOF_INVITATIONS_ENV.1));
    for (flavor, environment, monolith, split) in [
        (FleetFlavor::Development, &none, dev, [None, None, None]),
        (FleetFlavor::Development, &shell, set.clone(), set),
        (FleetFlavor::Proof, &none, [None, None, None], proof.clone()),
        (FleetFlavor::Proof, &shell, [None, None, None], proof),
    ] {
        let of = |env: &BTreeMap<String, String>| keys.map(|key| env.get(key).cloned());
        let spec = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(of(&spec.env), monolith, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let want = if svc.name == "companies-svc" {
                split.clone()
            } else {
                [None, None, None]
            };
            assert_eq!(of(&svc.env), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// The key of the provider secrets comes from the shell in the development fleets and is fixed in the `Proof` ones, and
/// only the process that hosts payments has it.
#[test]
fn the_payments_key_reaches_only_the_process_that_hosts_payments() {
    let shell = ambient(&[PAYMENTS_SECRETS_KEK_ENV]);
    let value = shell.value(PAYMENTS_SECRETS_KEK_ENV);
    let none = EnvironmentSnapshot::from_values([]);
    for (flavor, environment, want) in [
        (FleetFlavor::Development, &none, None),
        (FleetFlavor::Development, &shell, value),
        (FleetFlavor::Proof, &none, Some(PROOF_PAYMENTS_SECRETS_KEK)),
        (FleetFlavor::Proof, &shell, Some(PROOF_PAYMENTS_SECRETS_KEK)),
    ] {
        let of = |env: &BTreeMap<String, String>| env.get(PAYMENTS_SECRETS_KEK_ENV).cloned();
        let want = want.map(str::to_owned);
        let monolith = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(of(&monolith.env), want, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let want = want.clone().filter(|_| svc.name == "payments-svc");
            assert_eq!(of(&svc.env), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// A shell sets the days to ask for a return in the development fleets, and there only for the process that
/// hosts shipping.
#[test]
fn the_return_days_reach_only_the_process_that_hosts_shipping() {
    let shell = ambient(&[SHIPPING_RETURN_DAYS_ENV]);
    let value = shell.value(SHIPPING_RETURN_DAYS_ENV).unwrap().to_owned();
    for (flavor, want) in [(FleetFlavor::Development, Some(&value)), (FleetFlavor::Proof, None)] {
        let monolith = game_backend_monolith(&inputs(), flavor, &shell);
        assert_eq!(monolith.env.get(SHIPPING_RETURN_DAYS_ENV), want, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, &shell).services() {
            let want = want.filter(|_| svc.name == "shipping-svc");
            assert_eq!(svc.env.get(SHIPPING_RETURN_DAYS_ENV), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// The pretended carrier moves parcels by itself in a local monolith and only by a click in the shipping-svc of the split
/// `Proof` fleet; its monolith has none. A shell reaches the development fleets only.
#[test]
fn the_carrier_reaches_only_the_process_that_hosts_shipping() {
    let keys = [SHIPPING_CARRIER_PROVIDER_ENV, SHIPPING_FAKE_CARRIER_STEP_SECONDS_ENV];
    let shell = ambient(&keys);
    let set = keys.map(|key| shell.value(key).map(str::to_owned));
    let none = EnvironmentSnapshot::from_values([]);
    let (dev, proof) = ([Some("fake".into()), None], [Some("fake".into()), Some("0".into())]);
    for (flavor, environment, monolith, split) in [
        (FleetFlavor::Development, &none, dev, [None, None]),
        (FleetFlavor::Development, &shell, set.clone(), set),
        (FleetFlavor::Proof, &none, [None, None], proof.clone()),
        (FleetFlavor::Proof, &shell, [None, None], proof),
    ] {
        let of = |env: &BTreeMap<String, String>| keys.map(|key| env.get(key).cloned());
        let spec = game_backend_monolith(&inputs(), flavor, environment);
        assert_eq!(of(&spec.env), monolith, "{flavor:?} monolith");
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, environment).services() {
            let want = if svc.name == "shipping-svc" {
                split.clone()
            } else {
                [None, None]
            };
            assert_eq!(of(&svc.env), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// A shell sets the smallest total of an order with a promo code in the development fleets, and there only for
/// the process that hosts store.
#[test]
fn the_smallest_payable_total_reaches_only_the_process_that_hosts_store() {
    let shell = ambient(&[STORE_SMALLEST_PAYABLE_ENV]);
    let value = shell.value(STORE_SMALLEST_PAYABLE_ENV).unwrap().to_owned();
    for (flavor, want) in [(FleetFlavor::Development, Some(&value)), (FleetFlavor::Proof, None)] {
        let monolith = game_backend_monolith(&inputs(), flavor, &shell);
        assert_eq!(
            monolith.env.get(STORE_SMALLEST_PAYABLE_ENV),
            want,
            "{flavor:?} monolith"
        );
        for svc in game_backend_fleet_with_environment(&inputs(), flavor, &shell).services() {
            let want = want.filter(|_| svc.name == "store-svc");
            assert_eq!(svc.env.get(STORE_SMALLEST_PAYABLE_ENV), want, "{flavor:?} {}", svc.name);
        }
    }
}

/// A shell sets how often the products of the alerts are read, how long an alert waits and which of its mails go out
/// in the development fleets, and there only for the process that hosts wishes.
#[test]
fn the_alert_settings_reach_only_the_process_that_hosts_wishes() {
    for key in [
        WISHES_ALERT_READ_SECONDS_ENV,
        WISHES_ALERT_DAYS_ENV,
        WISHES_ALERT_MAILS_ENV,
        WISHES_ALERT_MAILS_PER_HOUR_ENV,
    ] {
        let shell = ambient(&[key]);
        let value = shell.value(key).unwrap().to_owned();
        for (flavor, want) in [(FleetFlavor::Development, Some(&value)), (FleetFlavor::Proof, None)] {
            let monolith = game_backend_monolith(&inputs(), flavor, &shell);
            assert_eq!(monolith.env.get(key), want, "{flavor:?} monolith {key}");
            for svc in game_backend_fleet_with_environment(&inputs(), flavor, &shell).services() {
                let want = want.filter(|_| svc.name == "wishes-svc");
                assert_eq!(svc.env.get(key), want, "{flavor:?} {} {key}", svc.name);
            }
        }
    }
}

/// Every fleet has the invented lockers, whatever the shell holds, and only in the process that hosts shipping.
#[test]
fn the_source_of_lockers_is_pinned_for_the_process_that_hosts_shipping() {
    let (key, value) = POINTS_PROVIDER_ENV;
    for shell in [EnvironmentSnapshot::from_values([]), ambient(&[key])] {
        for flavor in [FleetFlavor::Development, FleetFlavor::Proof] {
            let monolith = game_backend_monolith(&inputs(), flavor, &shell);
            assert_eq!(
                monolith.env.get(key).map(String::as_str),
                Some(value),
                "{flavor:?} monolith"
            );
            for svc in game_backend_fleet_with_environment(&inputs(), flavor, &shell).services() {
                let want = (svc.name == "shipping-svc").then_some(value);
                assert_eq!(svc.env.get(key).map(String::as_str), want, "{flavor:?} {}", svc.name);
            }
        }
    }
}
