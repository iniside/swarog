use super::*;
use crate::test_support::{profile, run, TempDir};

#[test]
fn root_prefers_tracker_config_dir() {
    let env = Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", "/cfg"),
        ("APPDATA", "/a"),
        ("XDG_CONFIG_HOME", "/x"),
        ("HOME", "/h"),
    ]);
    assert_eq!(root(&env).unwrap(), PathBuf::from("/cfg"));
}

#[test]
fn root_falls_back_by_platform_then_home() {
    let all = Env::from_pairs(&[("APPDATA", "/a"), ("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")]);
    let base = if cfg!(windows) { "/a" } else { "/x" };
    assert_eq!(root(&all).unwrap(), Path::new(base).join("swarog-tracker"));
    let home = Env::from_pairs(&[("TRACKER_CONFIG_DIR", ""), ("HOME", "/h")]);
    assert_eq!(
        root(&home).unwrap(),
        Path::new("/h").join(".config").join("swarog-tracker")
    );
    assert!(matches!(root(&Env::default()), Err(Fail::Failed { .. })));
}

fn add(dir: &TempDir, name: &str, extra: &[&str]) -> (i32, String, String) {
    let key = dir.path.join(format!("{name}.key"));
    fs::write(&key, "secret-key\n").unwrap();
    let mut argv = vec![
        "profile",
        "add",
        name,
        "--gateway",
        "http://127.0.0.1:1/",
        "--api-key-file",
        key.to_str().unwrap(),
    ];
    argv.extend_from_slice(extra);
    run(&dir.env(), &argv)
}

#[test]
fn profile_add_stores_the_profile_and_the_first_becomes_default() {
    let dir = TempDir::new();
    let (code, out, err) = add(&dir, "me", &[]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("added (default)"), "{out}");
    let store = dir.store();
    let me = store.profile("me").unwrap().unwrap();
    assert_eq!(me, profile("http://127.0.0.1:1").with_key("secret-key"));
    assert_eq!(store.settings().unwrap().default_profile.as_deref(), Some("me"));

    let (code, _, err) = add(&dir, "bot", &["--client-id", "other-cli", "--project", "TRK"]);
    assert_eq!(code, 0, "{err}");
    let bot = store.profile("bot").unwrap().unwrap();
    assert_eq!(
        (bot.client_id.as_str(), bot.project.as_deref()),
        ("other-cli", Some("TRK"))
    );
    assert_eq!(store.settings().unwrap().default_profile.as_deref(), Some("me"));
}

#[test]
fn profile_add_refuses_an_existing_profile() {
    let dir = TempDir::new();
    assert_eq!(add(&dir, "me", &[]).0, 0);
    let (code, _, err) = add(&dir, "me", &["--project", "X"]);
    assert_eq!(code, 1);
    assert!(err.contains("exists"), "{err}");
    assert_eq!(dir.store().profile("me").unwrap().unwrap().project, None);
}

#[test]
fn profile_add_usage_errors_exit_2() {
    let dir = TempDir::new();
    let env = dir.env();
    assert_eq!(run(&env, &["profile", "add", "me", "--api-key-file", "k"]).0, 2);
    assert_eq!(add(&dir, "../x", &[]).0, 2);
    assert_eq!(add(&dir, "me", &["--model", "x"]).0, 2);
    assert_eq!(add(&dir, "me", &["extra"]).0, 2);
    assert_eq!(
        run(
            &env,
            &["profile", "add", "me", "--gateway", "ftp://x", "--api-key-file", "k"]
        )
        .0,
        2
    );
    assert_eq!(run(&env, &["profile", "nope"]).0, 2);
    assert!(dir.store().profile_names().unwrap().is_empty());
}

#[test]
fn profile_list_and_use() {
    let dir = TempDir::new();
    assert_eq!(add(&dir, "me", &[]).0, 0);
    assert_eq!(add(&dir, "bot", &[]).0, 0);
    let (code, out, err) = run(&dir.env(), &["profile", "use", "bot"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("bot"));

    let (code, out, _) = run(&dir.env(), &["--json", "profile", "list"]);
    assert_eq!(code, 0);
    assert!(!out.contains("secret-key"), "{out}");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["default"], "bot");
    let names: Vec<_> = listed["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bot", "me"]);
    assert_eq!(listed["profiles"][0]["logged_in"], false);

    let (code, out, _) = run(&dir.env(), &["profile", "list"]);
    assert_eq!(code, 0);
    assert!(out.lines().any(|line| line.starts_with("* bot")), "{out}");
}

#[test]
fn profile_use_refuses_an_unknown_profile() {
    let dir = TempDir::new();
    assert_eq!(add(&dir, "me", &[]).0, 0);
    let (code, _, err) = run(&dir.env(), &["profile", "use", "ghost"]);
    assert_eq!(code, 1);
    assert!(err.contains("ghost"), "{err}");
    assert_eq!(dir.store().settings().unwrap().default_profile.as_deref(), Some("me"));
}

fn selected(env: &Env, flag: Option<&str>, store: &Store) -> Result<String, Fail> {
    let ctx = Ctx {
        env,
        json: false,
        profile: flag.map(str::to_string),
        session: None,
        config_dir: None,
    };
    select(&ctx, store).map(|(name, _)| name)
}

#[test]
fn select_takes_the_flag_then_the_env_then_the_default() {
    let dir = TempDir::new();
    for name in ["me", "bot", "ci"] {
        assert_eq!(add(&dir, name, &[]).0, 0);
    }
    let store = dir.store();
    let path = dir.path.to_str().unwrap();
    let with_env = Env::from_pairs(&[("TRACKER_CONFIG_DIR", path), ("TRACKER_PROFILE", "bot")]);
    assert_eq!(selected(&with_env, Some("ci"), &store).unwrap(), "ci");
    assert_eq!(selected(&with_env, None, &store).unwrap(), "bot");
    assert_eq!(selected(&dir.env(), None, &store).unwrap(), "me");
}

#[test]
fn a_missing_profile_refuses_and_never_falls_back() {
    let dir = TempDir::new();
    let store = dir.store();
    assert!(
        matches!(selected(&dir.env(), None, &store), Err(Fail::Failed { message, .. }) if message.contains("no profile chosen"))
    );

    assert_eq!(add(&dir, "me", &[]).0, 0);
    let path = dir.path.to_str().unwrap();
    let ghost_env = Env::from_pairs(&[("TRACKER_CONFIG_DIR", path), ("TRACKER_PROFILE", "ghost")]);
    assert!(
        matches!(selected(&ghost_env, None, &store), Err(Fail::Failed { message, .. }) if message.contains("ghost"))
    );
    assert!(
        matches!(selected(&dir.env(), Some("ghost"), &store), Err(Fail::Failed { message, .. }) if message.contains("ghost"))
    );
}

fn set_key(dir: &TempDir, profile: Option<&str>, input: &str, rest: &[&str]) -> Result<(), Fail> {
    let env = dir.env();
    let ctx = Ctx {
        env: &env,
        json: false,
        profile: profile.map(str::to_string),
        session: None,
        config_dir: None,
    };
    let args = args::parse(&[]).unwrap();
    set_key_from(&ctx, &args, rest, &mut input.as_bytes(), &mut Vec::new())
}

#[test]
fn set_key_reads_stdin_and_clears_the_inherited_flag() {
    let dir = TempDir::new();
    assert_eq!(add(&dir, "me", &[]).0, 0);
    let store = dir.store();
    let mut inherited = store.profile("me").unwrap().unwrap();
    inherited.api_key_inherited = true;
    store.save_profile("me", &inherited).unwrap();
    assert!(require_own_key(&store.profile("me").unwrap().unwrap()).is_err());

    set_key(&dir, Some("me"), "  fresh-key \nignored\n", &[]).unwrap();
    let me = store.profile("me").unwrap().unwrap();
    assert_eq!((me.api_key.as_str(), me.api_key_inherited), ("fresh-key", false));
    assert!(require_own_key(&me).is_ok());
}

#[test]
fn set_key_refuses_an_empty_stdin_and_an_argument() {
    let dir = TempDir::new();
    assert_eq!(add(&dir, "me", &[]).0, 0);
    assert!(matches!(set_key(&dir, Some("me"), "\n", &[]), Err(Fail::Failed { .. })));
    assert!(matches!(
        set_key(&dir, Some("me"), "k\n", &["the-key"]),
        Err(Fail::Usage(_))
    ));
    assert_eq!(run(&dir.env(), &["profile", "set-key", "the-key"]).0, 2);
    assert_eq!(dir.store().profile("me").unwrap().unwrap().api_key, "secret-key");
}

#[test]
fn require_own_key_names_the_remedy() {
    let mut inherited = profile("http://x");
    inherited.api_key_inherited = true;
    assert!(
        matches!(require_own_key(&inherited), Err(Fail::Failed { message, .. }) if message == "set this profile's own key: tracker profile set-key")
    );
}

impl Profile {
    fn with_key(mut self, key: &str) -> Self {
        self.api_key = key.to_string();
        self
    }
}

#[cfg(unix)]
#[test]
fn written_files_and_created_dirs_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let path = dir.path.join("fresh").join("tokens").join("me.json");
    write_json(&path, &json!({ "a": 1 })).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert_eq!(mode(&dir.path.join("fresh")), 0o700);
}

#[test]
fn a_profile_name_ending_in_lore_is_refused() {
    assert!(
        valid_name("bot.lore").is_err(),
        "its tokens would be profile `bot`'s Lore slot"
    );
    assert!(valid_name("bot.lorex").is_ok());
}

#[test]
fn config_dir_override_beats_env_in_store_session_and_profile_list() {
    let env_dir = TempDir::new();
    let flag_dir = TempDir::new();
    assert_eq!(add(&env_dir, "from-env", &[]).0, 0);
    assert_eq!(add(&flag_dir, "from-flag", &[]).0, 0);

    let env = env_dir.env();
    let flag_path = flag_dir.path.to_str().unwrap();
    assert_eq!(root_with(&env, Some(flag_path)).unwrap(), flag_dir.path);
    assert!(matches!(root_with(&env, Some("   ")), Err(Fail::Usage(_))));
    let opened = Store::open_with(&env, Some(flag_path)).unwrap();
    assert_eq!(opened.profile_names().unwrap(), ["from-flag"]);

    let (code, out, err) = run(&env, &["--config-dir", flag_path, "--json", "profile", "list"]);
    assert_eq!(code, 0, "{err}");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["default"], "from-flag");
    assert_eq!(listed["profiles"][0]["name"], "from-flag");

    let ctx = Ctx {
        env: &env,
        json: false,
        profile: None,
        session: None,
        config_dir: Some(flag_path.to_string()),
    };
    let session = crate::http::Session::open(&ctx).unwrap();
    assert_eq!(session.name(), "from-flag");
}

#[test]
fn settings_deserialize_without_slots_and_roundtrip_with_slots() {
    let dir = TempDir::new();
    let path = dir.path.join("config.json");
    fs::write(&path, r#"{"default_profile":"me"}"#).unwrap();
    let legacy = dir.store().settings().unwrap();
    assert_eq!(legacy.default_profile.as_deref(), Some("me"));
    assert_eq!(legacy.slots, None);

    dir.store().save_settings(&legacy).unwrap();
    let saved_text = fs::read_to_string(&path).unwrap();
    assert!(!saved_text.contains("slots"), "{saved_text}");

    let with_slots = Settings {
        default_profile: Some("me".into()),
        slots: Some(SlotSettings {
            root: Some("G:/lore-work".into()),
            store: Some("G:/lore-stores".into()),
            remote: Some("lore://swarog.arcx.dev/swarog".into()),
            limit: Some(4),
            sweep: Some("sweeper".into()),
        }),
    };
    dir.store().save_settings(&with_slots).unwrap();
    let loaded = dir.store().settings().unwrap();
    assert_eq!(loaded.slots, with_slots.slots);
}
