use super::super::*;
use super::support::*;

// ---- env-knob parsing (dev knobs, explicit-only conventions) ------------------

/// The startup read takes the name from `ADMIN_DEPLOYMENT_NAME` and from no other variable.
#[test]
fn deployment_name_is_read_from_its_variable() {
    with_env("ADMIN_DEPLOYMENT_NAME", Some(" emberline-prod "), || {
        assert_eq!(deployment_from_env().as_deref(), Some("emberline-prod"));
    });
    with_env("ADMIN_DEPLOYMENT_NAME", None, || {
        assert_eq!(deployment_from_env(), None)
    });
}

/// The deployment name is trimmed; unset and blank draw "—"; the subtitle carries the workspace version.
#[test]
fn deployment_name_and_subtitle() {
    assert_eq!(
        deployment_name(Some("  emberline-prod \n".to_string())).as_deref(),
        Some("emberline-prod")
    );
    assert_eq!(deployment_name(Some("   ".to_string())), None);
    assert_eq!(deployment_name(None), None);
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(
        dashboard_subtitle(Some("emberline-prod")),
        format!("emberline-prod · Swarog {v}")
    );
    assert_eq!(dashboard_subtitle(None), format!("— · Swarog {v}"));
}

/// `admin_open_explicitly_on` matches the apikeys/gateway truthy set, case-insensitively.
#[test]
fn admin_open_truthy_parsing() {
    for (val, want) in [
        (Some("1"), true),
        (Some("true"), true),
        (Some("ON"), true),
        (Some("TrUe"), true),
        (Some("0"), false),
        (Some("no"), false),
        (Some(""), false),
        (None, false),
    ] {
        with_env("ADMIN_OPEN", val, || {
            assert_eq!(admin_open_explicitly_on(), want, "ADMIN_OPEN={val:?}");
        });
    }
}

/// `ADMIN_COOKIE_SECURE` is fail-closed: Secure stays ON unless EXPLICITLY falsy.
#[test]
fn cookie_secure_knob_parsing() {
    for (val, want) in [
        (None, true),
        (Some("1"), true),
        (Some("yes"), true),
        (Some(""), true),
        (Some("0"), false),
        (Some("false"), false),
        (Some("OFF"), false),
    ] {
        with_env("ADMIN_COOKIE_SECURE", val, || {
            assert_eq!(cookie_secure_on(), want, "ADMIN_COOKIE_SECURE={val:?}");
        });
    }
}

#[test]
fn backoff_is_exponential_and_capped() {
    assert_eq!(backoff_secs(5), 32);
    assert_eq!(backoff_secs(6), 64);
    assert_eq!(backoff_secs(9), 512);
    assert_eq!(backoff_secs(10), 900);
    assert_eq!(backoff_secs(100), 900);
    assert_eq!(backoff_secs(-1), 900, "nonsense input stays at the cap, never panics");
}

/// The consistency table (C18): `normalize_username` and the login path's own
/// `!username.is_empty() && username_within_cap(...)` check on the TRIMMED value
/// must agree on every case, or a CLI-created account and the login handler could
/// disagree about which usernames are usable (the zombie-account defect).
#[test]
fn normalize_username_agrees_with_login_validity_check() {
    let cap = MAX_USERNAME_BYTES;
    let padded_at_cap = format!("  {}  ", "a".repeat(cap));
    let cases: &[(&str, &str)] = &[
        ("empty", ""),
        ("whitespace-only", "   "),
        ("exactly-at-cap", &"a".repeat(cap)),
        ("one-over-cap", &"a".repeat(cap + 1)),
        ("padded-under-cap", "  alice  "),
        ("padded-exactly-at-cap-after-trim", &padded_at_cap),
    ];
    for (label, input) in cases {
        let normalize_ok = normalize_username(input).is_ok();
        // Mirrors the OLD inline check `login_submit` used to run directly (now
        // routed through `normalize_username` too) — trim, then the same cap fn.
        let trimmed = input.trim();
        let login_ok = !trimmed.is_empty() && username_within_cap(trimmed);
        assert_eq!(
            normalize_ok, login_ok,
            "{label}: normalize_username()={normalize_ok} login-style check={login_ok} for {input:?}"
        );
    }
}

#[test]
fn normalize_username_trims_and_rejects_empty_or_over_cap() {
    assert_eq!(normalize_username("  alice  ").unwrap(), "alice");
    assert_eq!(normalize_username("bob").unwrap(), "bob");
    assert!(normalize_username("").is_err());
    assert!(normalize_username("   ").is_err());
    assert!(normalize_username(&"a".repeat(MAX_USERNAME_BYTES + 1)).is_err());
    assert!(
        normalize_username(&"a".repeat(MAX_USERNAME_BYTES)).is_ok(),
        "exactly at the cap is accepted"
    );
}

#[test]
fn password_roundtrip() {
    let h = hash_password("hunter2").unwrap();
    assert!(verify_password(&h, "hunter2"), "correct password rejected");
    assert!(!verify_password(&h, "wrong"), "wrong password accepted");
    assert!(!verify_password("not-a-hash", "hunter2"), "garbage hash accepted");
}
