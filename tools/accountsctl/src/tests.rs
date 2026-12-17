use super::{create_client_spec, created_lines, exists_code, flag_of};
use accounts::ClientField;

#[test]
fn create_client_flags_build_the_spec() {
    let flags = [
        "--name",
        "Lore portal",
        "--confidential",
        "--grant",
        "authorization_code",
        "--grant",
        "refresh_token",
        "--audience",
        "lore-cli",
        "--redirect-uri",
        "https://lore.example/callback",
        "--scope",
        "openid",
        "--root-domain",
        "lore.example",
        "--default-audience",
        "https://lore.example",
    ];
    let spec = create_client_spec(&flags).unwrap();
    assert_eq!(spec.display_name, "Lore portal");
    assert!(spec.confidential);
    assert_eq!(spec.grants, ["authorization_code", "refresh_token"]);
    assert_eq!(spec.audience, "lore-cli");
    assert_eq!(spec.default_audience.as_deref(), Some("https://lore.example"));
    assert_eq!(spec.redirect_uris, ["https://lore.example/callback"]);
    assert_eq!(spec.root_domains, ["lore.example"]);
    assert_eq!(spec.scopes, ["openid"]);
    assert_eq!(spec.device_code_ttl_secs, None);

    let public = create_client_spec(&["--public", "--name", "Lore CLI", "--grant", "refresh_token"]).unwrap();
    assert!(!public.confidential);
    assert_eq!(public.audience, "", "the module defaults a blank audience");
}

#[test]
fn malformed_create_client_flags_are_refused() {
    let refused: [(&[&str], &str); 7] = [
        (&["--grant", "refresh_token", "--public"], "--name is required"),
        (
            &["--name", "n", "--grant", "refresh_token"],
            "give one of --confidential and --public",
        ),
        (&["--name", "n", "--public", "--confidential"], "once"),
        (&["--name", "n", "--public", "--name", "m"], "--name is given twice"),
        (&["--name", "n", "--public", "--grant"], "--grant needs a value"),
        (&["--name", "n", "--public", "--client-secret", "s"], "unknown flag"),
        (
            &["--name", "n", "--public", "--audience", "a", "--audience", "b"],
            "--audience is given twice",
        ),
    ];
    for (flags, says) in refused {
        let err = create_client_spec(flags)
            .err()
            .unwrap_or_else(|| panic!("{flags:?} is refused"));
        assert!(err.contains(says), "{flags:?}: {err:?} names {says:?}");
    }
}

#[test]
fn each_refused_field_names_its_flag() {
    assert_eq!(flag_of(ClientField::Grants), "--grant");
    assert_eq!(flag_of(ClientField::RedirectUris), "--redirect-uri");
}

#[test]
fn client_exists_exit_code_separates_absent_from_error() {
    assert_eq!(exists_code(&Ok(Some("swarog".to_string()))), 0);
    assert_eq!(exists_code(&Ok(None)), 1);
    assert_eq!(exists_code(&Err(anyhow::anyhow!("db down"))), 2);
}

#[test]
fn created_client_prints_the_secret_only_when_it_has_one() {
    assert_eq!(
        created_lines("c1", Some("s3cret")),
        ["client_id=c1", "client_secret=s3cret"]
    );
    assert_eq!(created_lines("c2", None), ["client_id=c2"]);
}
