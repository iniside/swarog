use super::*;

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

#[test]
fn words_flags_and_globals_are_split() {
    let args = parse(&argv(&[
        "--profile",
        "bot",
        "profile",
        "add",
        "me",
        "--gateway=http://x",
        "--json",
    ]))
    .unwrap();
    assert_eq!(args.words, ["profile", "add", "me"]);
    assert!(args.json);
    assert_eq!(args.profile.as_deref(), Some("bot"));
    assert_eq!(args.value("gateway").unwrap(), Some("http://x"));
    assert_eq!(args.value("project").unwrap(), None);
}

#[test]
fn double_dash_ends_the_flags() {
    let args = parse(&argv(&["profile", "use", "--", "--json"])).unwrap();
    assert_eq!(args.words, ["profile", "use", "--json"]);
    assert!(!args.json);
}

#[test]
fn bad_flags_are_usage_errors() {
    for bad in [
        &["--nope"][..],
        &["--gateway"],
        &["--gateway", "--json"],
        &["--json=1"],
        &["--profile", "a", "--profile", "b"],
    ] {
        assert!(matches!(parse(&argv(bad)), Err(Fail::Usage(_))), "{bad:?}");
    }
}

#[test]
fn only_refuses_flags_outside_the_command() {
    let args = parse(&argv(&["--json", "--profile", "p", "--gateway", "g"])).unwrap();
    assert!(args.only(&["gateway"]).is_ok());
    assert!(matches!(args.only(&[]), Err(Fail::Usage(message)) if message.contains("--gateway")));
}

#[test]
fn session_and_config_dir_are_global_flags_and_validate_values() {
    let args = parse(&argv(&[
        "--session",
        " s-1 ",
        "--config-dir=/tmp/tracker",
        "profile",
        "list",
    ]))
    .unwrap();
    assert_eq!(args.session.as_deref(), Some("s-1"));
    assert_eq!(args.config_dir.as_deref(), Some("/tmp/tracker"));
    assert!(args.only(&[]).is_ok());

    for bad in [
        &["--session", ""][..],
        &["--session", "   "],
        &["--session=a\nb"],
        &["--session=a\rb"],
        &["--config-dir", ""],
        &["--config-dir=   "],
    ] {
        assert!(matches!(parse(&argv(bad)), Err(Fail::Usage(_))), "{bad:?}");
    }
}

#[test]
fn word_counts_are_checked() {
    assert_eq!(one_word(&["a"], "x").unwrap(), "a");
    assert!(one_word(&[], "x").is_err());
    assert!(one_word(&["a", "b"], "x").is_err());
    assert!(no_words(&[]).is_ok());
    assert!(no_words(&["a"]).is_err());
}
