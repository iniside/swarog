use super::*;

/// Runs `tracker` with `argv` and no environment: (exit code, stdout, stderr).
fn run_cli(argv: &[&str]) -> (i32, String, String) {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&argv, &config::Env::default(), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn help_on_a_prefix_lists_every_command_under_it() {
    for argv in [&["help", "mr"][..], &["mr", "--help"], &["mr", "-h"]] {
        let (code, out, err) = run_cli(argv);
        assert_eq!((code, err.as_str()), (0, ""), "{argv:?}");
        assert!(
            out.lines()
                .all(|line| line.starts_with("  mr ") || line.starts_with("   ")),
            "{argv:?}: {out}"
        );
        for command in ["  mr list ", "  mr create ", "  mr merge ", "  mr ready|close|reopen "] {
            assert!(out.contains(command), "{argv:?} misses {command}: {out}");
        }
    }
}

#[test]
fn main_commit_flags_pass_the_parser_and_reach_the_request() {
    let dir = std::env::temp_dir().join(format!("tracker-main-commit-flags-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let message = dir.join("message.txt");
    std::fs::write(&message, "subject\n").unwrap();
    let paths = dir.join("absent-paths.txt");
    let (message, paths) = (message.to_str().unwrap(), paths.to_str().unwrap());
    let spaced = ["main", "commit", "--message-file", message, "--paths-file", paths];
    let inline_message = format!("--message-file={message}");
    let inline_paths = format!("--paths-file={paths}");
    let inline = ["main", "commit", inline_message.as_str(), inline_paths.as_str()];
    for argv in [&spaced[..], &inline[..]] {
        let (code, _, err) = run_cli(argv);
        assert!(!err.contains("unknown flag"), "{argv:?}: {err}");
        assert_ne!(code, 0, "{argv:?}");
        assert!(
            err.contains("absent-paths.txt"),
            "{argv:?} did not reach reading the paths file: {err}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn help_on_milestone_lists_the_milestone_commands() {
    for argv in [&["help", "milestone"][..], &["milestone", "--help"]] {
        let (code, out, err) = run_cli(argv);
        assert_eq!((code, err.as_str()), (0, ""), "{argv:?}");
        assert!(
            out.lines()
                .all(|line| line.starts_with("  milestone ") || line.starts_with("   ")),
            "{argv:?}: {out}"
        );
        for command in ["  milestone list ", "  milestone show "] {
            assert!(out.contains(command), "{argv:?} misses {command}: {out}");
        }
    }
}

#[test]
fn help_on_roadmap_lists_the_roadmap_commands() {
    let (code, out, err) = run_cli(&["help", "roadmap"]);
    assert_eq!((code, err.as_str()), (0, ""));
    for command in ["list", "show", "create", "edit", "archive|reopen|delete"] {
        assert!(
            out.contains(&format!("  roadmap {command} ")),
            "misses {command}: {out}"
        );
    }
}

#[test]
fn help_on_one_command_prints_it_with_its_continuation_lines() {
    let (code, out, _) = run_cli(&["mr", "create", "--source", "x", "--help"]);
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert!(lines[0].starts_with("  mr create [--repo"), "{out}");
    assert!(lines[1].trim_start().starts_with("[--draft] [--reviewer"), "{out}");
    assert_eq!(run_cli(&["help", "mr", "create"]).2, "");
    assert_eq!(run_cli(&["help", "mr", "create"]).1, out);
    let (code, out, _) = run_cli(&["help", "mr", "close"]);
    assert_eq!((code, out.trim_end()), (0, "  mr ready|close|reopen <id>"));
}

#[test]
fn help_after_a_double_dash_is_passed_on() {
    let args = args::parse(&[
        "lore".into(),
        "--".into(),
        "commit".into(),
        "--help".into(),
        "-h".into(),
    ])
    .unwrap();
    assert!(!args.help);
    assert_eq!(args.words, ["lore", "commit", "--help", "-h"]);
    // Before the `--` it is help for the words before it.
    let (code, out, _) = run_cli(&["lore", "--help", "--", "status"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("  lore [--profile"), "{out}");
    // After it, the command runs with `--help` as its word.
    let (code, out, err) = run_cli(&["profile", "use", "--", "--help"]);
    assert_ne!(code, 0);
    assert_eq!(out, "");
    assert!(!err.contains("profile use"), "{err}");
}

#[test]
fn help_on_unknown_words_prints_the_command_list_and_exits_2() {
    for argv in [&["help", "mr", "nope"][..], &["nope", "--help"]] {
        let (code, out, err) = run_cli(argv);
        assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{argv:?}");
        let words = argv
            .iter()
            .filter(|word| !["help", "--help"].contains(word))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(err.starts_with(&format!("tracker: no command `{words}`")), "{err}");
        assert!(err.contains("  mr create ") && err.contains("  unlink "), "{err}");
        assert!(!err.contains("Writes name the user"), "the prose after the list: {err}");
    }
}

#[test]
fn the_never_paths_in_the_help_are_step_submits_own() {
    let listed = format!("113 a never path ({}),", step_submit::NEVER_PATHS.join(", "));
    assert!(USAGE.contains(&listed), "USAGE lacks {listed}");
}

#[test]
fn bare_help_prints_the_whole_usage() {
    for argv in [&[][..], &["help"], &["--help"]] {
        assert_eq!(run_cli(argv), (0, USAGE.to_string(), String::new()), "{argv:?}");
    }
    assert!(USAGE.contains("[--session <id>] [--config-dir <dir>]"), "{USAGE}");
    assert!(USAGE.contains("ANTIGRAVITY_ROOT_CONVERSATION_ID"), "{USAGE}");
    assert!(USAGE.contains("ANTIGRAVITY_CONVERSATION_ID"), "{USAGE}");
}

#[test]
fn session_and_config_dir_flags_flow_through_run_and_missing_error_names_antigravity() {
    let dir_env = crate::test_support::TempDir::new();
    let dir_flag = crate::test_support::TempDir::new();
    dir_flag
        .store()
        .save_profile("me", &crate::test_support::profile("http://127.0.0.1:9"))
        .unwrap();
    dir_flag
        .store()
        .save_settings(&config::Settings {
            default_profile: Some("me".into()),
            ..config::Settings::default()
        })
        .unwrap();
    let env = config::Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir_env.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "env-session"),
    ]);
    let flag_path = dir_flag.path.to_str().unwrap();

    let (code, _, err) = crate::test_support::run(
        &env,
        &["--config-dir", flag_path, "--session", "flag-session", "unclaim"],
    );
    assert_eq!(code, EXIT_USAGE, "{err}");
    assert!(err.contains("flag-session"), "{err}");
    assert!(!err.contains("env-session"), "{err}");

    let (code, _, err) = crate::test_support::run(&dir_flag.env(), &["unclaim"]);
    assert_eq!(code, EXIT_USAGE, "{err}");
    assert!(err.contains("ANTIGRAVITY_ROOT_CONVERSATION_ID"), "{err}");
    assert!(err.contains("--session"), "{err}");

    let (code, _, err) = crate::test_support::run(&env, &["--session", "", "profile", "list"]);
    assert_eq!(code, EXIT_USAGE, "{err}");
    assert!(err.contains("--session"), "{err}");

    let (code, _, err) = crate::test_support::run(&env, &["--config-dir", "", "profile", "list"]);
    assert_eq!(code, EXIT_USAGE, "{err}");
    assert!(err.contains("--config-dir"), "{err}");

    let (code, _, err) = crate::test_support::run(&env, &["lore", "--json", "--", "status"]);
    assert_eq!(code, EXIT_USAGE, "{err}");
    assert!(err.contains("--json"), "{err}");

    let (code, _, err) = crate::test_support::run(
        &env,
        &["--config-dir", flag_path, "--session", "s1", "lore", "--", "status"],
    );
    assert_ne!(code, EXIT_USAGE, "{err}");
}
