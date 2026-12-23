//! Pins every launcher copy of the dev `ACCOUNTS_SIGNING_KEK` to
//! `testdb::DEV_ACCOUNTS_SIGNING_KEK`, and every launcher's `ACCOUNTS_OIDC_ISSUER` to its own
//! front door. verifyctl sees testdb, processctl's fleet builders and weles's own fleet loader;
//! none of those launchers can depend on testdb themselves. Both compose files also give the
//! server the `LORE_LOGIN_AUDIENCE` lorehub's `migrate` requires.

use std::path::{Path, PathBuf};

use processctl::{
    game_backend_fleet_with_environment, game_backend_monolith, EnvironmentSnapshot, FleetFlavor, FleetInputs,
    ServiceSpec, PROOF_LORE_LOGIN_AUDIENCE,
};
use weles::manifest::{Port, ServiceDef};

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

/// The processctl packages that host accounts: the monolith and accounts' own process.
fn spec_hosts_accounts(service: &ServiceSpec) -> bool {
    matches!(service.executable_package, "server" | "accounts-svc")
}

/// Both processctl topologies, Development and Proof, hand accounts the testdb KEK.
#[test]
fn processctl_fleets_seal_with_the_testdb_kek() {
    let inputs = FleetInputs {
        database_url: "postgres://pin".into(),
        edge_ca_cert: "run/edge-ca.crt".into(),
        edge_ca_key: "run/edge-ca.key".into(),
    };
    let bare = EnvironmentSnapshot::from_values([]);
    for flavor in [FleetFlavor::Development, FleetFlavor::Proof] {
        let fleet = game_backend_fleet_with_environment(&inputs, flavor, &bare);
        let split: Vec<&ServiceSpec> = fleet.services().iter().filter(|s| spec_hosts_accounts(s)).collect();
        assert!(!split.is_empty(), "split {flavor:?} fleet hosts no accounts");
        let monolith = game_backend_monolith(&inputs, flavor, &bare);
        assert!(
            spec_hosts_accounts(&monolith),
            "monolith {flavor:?} does not host accounts"
        );
        let services = split.into_iter().map(|s| ("split", s)).chain([("monolith", &monolith)]);
        for (topology, service) in services {
            assert_eq!(
                service.env.get("ACCOUNTS_SIGNING_KEK").map(String::as_str),
                Some(testdb::DEV_ACCOUNTS_SIGNING_KEK),
                "{topology} {flavor:?} {}",
                service.name
            );
        }
    }
}

/// Every processctl process that boots webhooks (the monolith and webhooks-svc) hands it the testdb
/// webhooks KEK, in both fleet flavors; webhooks refuses to boot without one.
#[test]
fn processctl_fleets_seal_webhooks_with_the_testdb_kek() {
    let inputs = FleetInputs {
        database_url: "postgres://pin".into(),
        edge_ca_cert: "run/edge-ca.crt".into(),
        edge_ca_key: "run/edge-ca.key".into(),
    };
    let bare = EnvironmentSnapshot::from_values([]);
    for flavor in [FleetFlavor::Development, FleetFlavor::Proof] {
        let fleet = game_backend_fleet_with_environment(&inputs, flavor, &bare);
        let split = fleet.service("webhooks-svc").expect("the fleet has webhooks-svc");
        let monolith = game_backend_monolith(&inputs, flavor, &bare);
        for (topology, service) in [("split", split), ("monolith", &monolith)] {
            assert_eq!(
                service.env.get("WEBHOOKS_SECRETS_KEK").map(String::as_str),
                Some(testdb::DEV_WEBHOOKS_SECRETS_KEK),
                "{topology} {flavor:?} {}",
                service.name
            );
        }
    }
}

fn hosts_accounts(service: &ServiceDef) -> bool {
    service.pkg == "server" || service.pkg == "accounts-svc" || service.provider.as_deref() == Some("accounts")
}

fn is_front_door(service: &ServiceDef) -> bool {
    service.pkg == "server" || service.pkg == "gateway-svc" || service.provider.as_deref() == Some("gateway")
}

/// Every `weles/fleet*.toml`: each service hosting accounts (selected by executable package
/// `server` or `accounts-svc`) seals with the testdb KEK and names the fleet's front door as issuer.
#[test]
fn weles_fleets_seal_with_the_testdb_kek_and_name_their_front_door() {
    let mut fleets: Vec<PathBuf> = std::fs::read_dir(repo("weles"))
        .expect("read weles/")
        .map(|entry| entry.expect("weles/ entry").path())
        .filter(|path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
            name.starts_with("fleet") && name.ends_with(".toml")
        })
        .collect();
    fleets.sort();
    assert!(!fleets.is_empty(), "no weles/fleet*.toml found");
    for fleet in &fleets {
        let def = weles::fleet_toml::load(fleet).unwrap_or_else(|e| panic!("{fleet:?}: {e}"));
        let fronts: Vec<&ServiceDef> = def.services.iter().filter(|s| is_front_door(s)).collect();
        let [front] = fronts.as_slice() else {
            panic!("{fleet:?} has {} front doors, want one", fronts.len());
        };
        let Port::Literal(port) = front.http_port else {
            panic!("{fleet:?}: front door {} has no fixed port", front.name);
        };
        let issuer = format!("http://localhost:{port}/accounts/oidc");
        let accounts: Vec<&ServiceDef> = def.services.iter().filter(|s| hosts_accounts(s)).collect();
        assert!(!accounts.is_empty(), "{fleet:?} hosts no accounts");
        for service in accounts {
            let env = &service.env;
            assert_eq!(
                env.get("ACCOUNTS_SIGNING_KEK").map(String::as_str),
                Some(testdb::DEV_ACCOUNTS_SIGNING_KEK),
                "{fleet:?} {}",
                service.name
            );
            assert_eq!(
                env.get("ACCOUNTS_OIDC_ISSUER")
                    .map_or(accountsapi::DEFAULT_OIDC_ISSUER, String::as_str),
                issuer,
                "{fleet:?} {}",
                service.name
            );
        }
    }
}

/// The trimmed items of the `environment:` list under the `server:` service of a compose
/// file: a line scan, since verifyctl has no YAML parser and both files keep that layout.
fn server_environment(file: &str) -> Vec<String> {
    let text = std::fs::read_to_string(repo(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    let mut items = Vec::new();
    let mut in_environment = false;
    for line in text.lines().skip_while(|line| *line != "  server:").skip(1) {
        if !line.starts_with("    ") && !line.trim().is_empty() {
            break;
        }
        if line.starts_with("    ") && !line.starts_with("     ") {
            in_environment = line.trim() == "environment:";
        } else if in_environment {
            if let Some(item) = line.trim().strip_prefix("- ") {
                items.push(item.to_string());
            }
        }
    }
    assert!(!items.is_empty(), "{file} has no server environment");
    items
}

/// The compose tests below name compose.yaml and compose.dev.yaml; a new repo-root compose
/// file (`compose*` or `docker-compose*`, `.yaml` or `.yml`, e.g. a `compose.override.yml` that
/// `docker compose up` merges on its own) fails here until it is pinned too.
#[test]
fn compose_files_are_the_pinned_pair() {
    let mut files: Vec<String> = std::fs::read_dir(repo(""))
        .expect("read the repo root")
        .map(|entry| {
            entry
                .expect("repo root entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| {
            (name.starts_with("compose") || name.starts_with("docker-compose"))
                && (name.ends_with(".yaml") || name.ends_with(".yml"))
        })
        .collect();
    files.sort();
    assert_eq!(files, ["compose.dev.yaml", "compose.yaml"]);
}

/// compose.yaml passes both keys through to `server` bare, from the operator's shell.
#[test]
fn compose_passes_both_accounts_keys_through() {
    let items = server_environment("compose.yaml");
    for key in ["ACCOUNTS_SIGNING_KEK", "ACCOUNTS_OIDC_ISSUER", "WEBHOOKS_SECRETS_KEK"] {
        assert!(
            items.iter().any(|item| item == key),
            "compose.yaml server does not pass {key}"
        );
    }
}

/// lorehub's `migrate` refuses an unset `LORE_LOGIN_AUDIENCE`, so both compose files give the
/// server one: compose.yaml defaults it, compose.dev.yaml pins it.
#[test]
fn compose_files_give_the_server_the_lore_login_audience() {
    let operator = format!("LORE_LOGIN_AUDIENCE=${{LORE_LOGIN_AUDIENCE:-{PROOF_LORE_LOGIN_AUDIENCE}}}");
    let dev = format!("LORE_LOGIN_AUDIENCE={PROOF_LORE_LOGIN_AUDIENCE}");
    for (file, expect) in [("compose.yaml", operator), ("compose.dev.yaml", dev)] {
        let items = server_environment(file);
        let audience: Vec<&String> = items
            .iter()
            .filter(|item| item.starts_with("LORE_LOGIN_AUDIENCE"))
            .collect();
        assert_eq!(audience, [&expect], "{file}");
    }
}

/// Every image and compose file that starts the server selects the system allocator, and the images
/// carry the licence notices of Lore's crates.
#[test]
fn the_server_of_every_image_and_compose_file_runs_on_the_system_allocator() {
    for file in ["compose.yaml", "scripts/lorehub-export/compose.yaml"] {
        let items = server_environment(file);
        assert!(items.iter().any(|item| item == "LORE_ALLOCATOR=system"), "{file}");
    }
    for file in ["Dockerfile", "scripts/lorehub-export/Dockerfile"] {
        let text = std::fs::read_to_string(repo(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let server = text.split("\nFROM ").nth(1).expect("the stage after the builder");
        for line in [
            "ENV LORE_ALLOCATOR=system",
            "COPY --from=builder /src/core/loreclient/THIRD-PARTY-NOTICES.md /usr/share/doc/swarog/THIRD-PARTY-NOTICES.md",
        ] {
            assert!(server.lines().any(|l| l == line), "{file}: {line}");
        }
    }
}

/// The host-port expression compose.yaml publishes the server's 8080 on.
fn compose_http_port() -> String {
    let text = std::fs::read_to_string(repo("compose.yaml")).expect("read compose.yaml");
    let mapping = text
        .lines()
        .map(|line| line.trim().trim_start_matches("- ").trim_matches('"'))
        .find(|line| line.ends_with(":8080") && line.contains("${"))
        .expect("compose.yaml publishes 8080");
    let start = mapping.rfind("${").expect("a port expression");
    let end = start + mapping[start..].find('}').expect("a closed expression") + 1;
    mapping[start..end].to_string()
}

#[test]
fn compose_dev_seals_with_the_testdb_kek_and_names_the_published_port() {
    let items = server_environment("compose.dev.yaml");
    let values = |key: &str| -> Vec<String> {
        let prefix = format!("{key}=");
        items
            .iter()
            .filter_map(|item| item.strip_prefix(&prefix))
            .map(String::from)
            .collect()
    };
    assert_eq!(values("ACCOUNTS_SIGNING_KEK"), [testdb::DEV_ACCOUNTS_SIGNING_KEK]);
    assert_eq!(values("WEBHOOKS_SECRETS_KEK"), [testdb::DEV_WEBHOOKS_SECRETS_KEK]);
    let issuer = format!("http://localhost:{}/accounts/oidc", compose_http_port());
    assert_eq!(values("ACCOUNTS_OIDC_ISSUER"), [issuer]);
}
