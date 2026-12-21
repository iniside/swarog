use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::config::Env;
use crate::test_support::{Scripted, TempDir};

fn config(dir: &TempDir, limit: u32) -> SlotConfig {
    SlotConfig {
        root: dir.path.join("work"),
        store: dir.path.join("stores"),
        remote: "lore://example/swarog".to_string(),
        limit,
    }
}

fn scan(files: &[&str]) -> String {
    let mut lines = vec![r#"{"tagName":"repositoryStatusRevision","data":{"branchName":"swg-1"}}"#.to_string()];
    for path in files {
        lines.push(format!(
            r#"{{"tagName":"repositoryStatusFile","data":{{"path":"{path}","type":"file","flagStaged":false}}}}"#
        ));
    }
    lines.push(r#"{"tagName":"complete","data":{"status":0}}"#.to_string());
    lines.join("\n")
}

fn steps(runner: &Scripted) -> LoreSteps<'_> {
    LoreSteps {
        runner,
        program: "lore".to_string(),
        token: Some("token".to_string()),
        dir: None,
    }
}

#[test]
fn pick_creates_slot_1_then_slot_2_and_a_session_reuses_its_free_slot() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    let first = pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    assert_eq!((first.slot, first.state), (1, SlotState::Cloning));
    assert_eq!(first.path, dir.path.join("work").join("slot-1"));
    assert_eq!((first.session.as_str(), first.task.as_str()), ("s1", "SWG-1"));
    let second = pick(&store, &config, "s2", "implementer", "SWG-2").unwrap();
    assert_eq!(second.slot, 2);
    assert_eq!(pick(&store, &config, "s2", "implementer", "swg-2").unwrap().slot, 2);
    free(&store, "SWG-1").unwrap();
    let next = pick(&store, &config, "s1", "implementer", "SWG-3").unwrap();
    assert_eq!((next.slot, next.task.as_str()), (1, "SWG-3"));
    assert_eq!(all(&store).unwrap().len(), 2);
}

#[test]
fn a_session_prefers_its_own_free_slot_and_takes_another_free_one_when_its_slot_is_busy() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    pick(&store, &config, "s2", "implementer", "SWG-2").unwrap();
    pick(&store, &config, "s3", "implementer", "SWG-3").unwrap();
    free(&store, "SWG-2").unwrap();
    free(&store, "SWG-3").unwrap();
    assert_eq!(pick(&store, &config, "s3", "implementer", "SWG-4").unwrap().slot, 3);
    let taken = pick(&store, &config, "s1", "implementer", "SWG-5").unwrap();
    assert_eq!((taken.slot, taken.session.as_str()), (2, "s1"));
}

#[test]
fn the_limit_gives_115_listing_each_slot() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 1));
    pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    match pick(&store, &config, "s2", "implementer", "SWG-2") {
        Err(Fail::Step {
            code, state, message, ..
        }) => {
            assert_eq!((code, state.as_str()), (EXIT_NO_SLOT, "no-free-slot"));
            assert!(message.contains("slot-1 session s1 task SWG-1"), "{message}");
        }
        other => panic!("expected 115, got {other:?}"),
    }
    assert!(leased(&store, "SWG-2").unwrap().is_none());
}

#[test]
fn free_keeps_the_session_and_leased_finds_none_after_it() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    pick(&store, &config, "s1", "implementer", "SWG-7").unwrap();
    assert_eq!(leased(&store, "swg-7").unwrap().map(|lease| lease.slot), Some(1));
    let freed = free(&store, "SWG-7").unwrap().unwrap();
    assert_eq!((freed.session.as_str(), freed.task.as_str()), ("s1", ""));
    assert!(leased(&store, "SWG-7").unwrap().is_none());
    assert_eq!(all(&store).unwrap()[0].session, "s1");
    assert!(free(&store, "SWG-7").unwrap().is_none());
}

#[test]
fn release_refuses_a_dirty_slot_and_force_clears_it() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    let lease = pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    let dirty = Scripted::new(vec![(0, scan(&["tools/a.rs", ".claude/launch.json"]))]);
    let refused = release_slot(&store, 1, Some(&steps(&dirty))).unwrap_err();
    assert!(refused.message().contains("tools/a.rs"), "{refused:?}");
    assert!(!refused.message().contains("launch.json"), "{refused:?}");
    assert_eq!(dirty.dirs(), vec![Some(lease.path.clone())]);
    assert_eq!(dirty.commands(), vec!["--json status --scan"]);
    assert_eq!(leased(&store, "SWG-1").unwrap().map(|lease| lease.slot), Some(1));
    let before = release_slot(&store, 1, None).unwrap();
    assert_eq!(before.task, "SWG-1");
    assert!(leased(&store, "SWG-1").unwrap().is_none());
}

#[test]
fn release_clears_a_slot_whose_only_changes_are_never_paths() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    let clean = Scripted::new(vec![(0, scan(&[".claude/launch.json", "target/"]))]);
    release_slot(&store, 1, Some(&steps(&clean))).unwrap();
    assert!(leased(&store, "SWG-1").unwrap().is_none());
    assert_eq!(all(&store).unwrap()[0].session, "s1");
}

#[test]
fn slot_commands_list_and_force_release_through_the_cli() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    let env = dir.env();
    let (code, out, _) = cli(&env, &["slot", "list", "--format", "json"]);
    assert_eq!(code, 0);
    let listed: Vec<SlotLease> = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(listed[0].task, "SWG-1");
    let (code, out, _) = cli(&env, &["slot", "list"]);
    assert_eq!(code, 0);
    assert!(
        out.starts_with("slot-1  ") && out.contains("  cloning  s1  SWG-1  "),
        "{out}"
    );
    let (code, out, err) = cli(&env, &["slot", "release", "slot-1", "--force"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("left as they are"), "{out}");
    assert!(leased(&store, "SWG-1").unwrap().is_none());
    assert_eq!(cli(&env, &["slot", "release", "x"]).0, crate::EXIT_USAGE);
}

fn cli(env: &Env, argv: &[&str]) -> (i32, String, String) {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = crate::run(&argv, env, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn a_second_pick_waits_for_the_lease_lock() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    let held = lease_lock(&store).unwrap();
    let (sent, picked) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let lease = pick(&store, &config, "s2", "implementer", "SWG-2").unwrap();
        sent.send(Instant::now()).unwrap();
        lease
    });
    thread::sleep(Duration::from_millis(300));
    assert!(picked.try_recv().is_err(), "pick ran under someone else's lease lock");
    let released = Instant::now();
    drop(held);
    assert!(picked.recv().unwrap() >= released);
    assert_eq!(waiter.join().unwrap().slot, 1);
}

#[test]
fn a_second_main_lock_waits_and_names_the_holder_once() {
    let dir = TempDir::new();
    let store = dir.store();
    let held = main_lock(&store, "git commit", &mut Vec::new()).unwrap();
    let (sent, taken) = mpsc::channel();
    let other = store.clone();
    let waiter = thread::spawn(move || {
        let mut err = Vec::new();
        let lock = main_lock(&other, "lore push", &mut err).unwrap();
        sent.send(Instant::now()).unwrap();
        drop(lock);
        String::from_utf8(err).unwrap()
    });
    thread::sleep(WAIT_NOTICE + Duration::from_millis(500));
    assert!(taken.try_recv().is_err(), "the main lock was taken over");
    let released = Instant::now();
    drop(held);
    assert!(taken.recv().unwrap() >= released);
    let said = waiter.join().unwrap();
    let notice = format!("waiting for the main folder lock held by {}", std::process::id());
    assert_eq!(said.matches(&notice).count(), 1, "{said}");
    assert!(said.contains("(git commit)"), "{said}");
}

#[test]
fn a_released_main_lock_leaves_no_holder_for_a_waiter_to_name() {
    let dir = TempDir::new();
    let store = dir.store();
    let holder = store.slots_dir().join("main.holder");
    let held = main_lock(&store, "git commit", &mut Vec::new()).unwrap();
    assert!(fs::read_to_string(&holder).unwrap().contains("git commit"));
    drop(held);
    assert!(!holder.exists(), "the released holder stayed in main.holder");
    let again = main_lock(&store, "lore push", &mut Vec::new()).unwrap();
    assert!(fs::read_to_string(&holder).unwrap().contains("lore push"));
    drop(again);
}

#[test]
fn ready_marks_a_cloning_lease_ready_and_keeps_its_task() {
    let dir = TempDir::new();
    let (store, config) = (dir.store(), config(&dir, 3));
    pick(&store, &config, "s1", "implementer", "SWG-1").unwrap();
    let lease = ready(&store, 1).unwrap();
    assert_eq!((lease.state, lease.task.as_str()), (SlotState::Ready, "SWG-1"));
    assert_eq!(all(&store).unwrap()[0].state, SlotState::Ready);
    assert!(ready(&store, 2).is_err());
}

#[test]
fn main_run_returns_the_childs_code() {
    let dir = TempDir::new();
    let shell: &[&str] = if cfg!(windows) {
        &["cmd", "/C", "exit 7"]
    } else {
        &["sh", "-c", "exit 7"]
    };
    let mut argv = vec!["main", "run", "--"];
    argv.extend_from_slice(shell);
    assert_eq!(cli(&dir.env(), &argv).0, 7);
    assert_eq!(cli(&dir.env(), &["main", "run", "cmd"]).0, crate::EXIT_USAGE);
    assert_eq!(cli(&dir.env(), &["main", "run", "--"]).0, crate::EXIT_USAGE);
}

#[test]
fn resolve_reads_env_and_config_json_and_env_overrides() {
    let dir = TempDir::new();
    let store = dir.store();
    assert_eq!(SlotConfig::resolve(&Env::from_pairs(&[]), &store).unwrap(), None);

    let full = [
        ("TRACKER_SLOT_ROOT", "G:/lore-work"),
        ("TRACKER_SLOT_STORE", "G:/lore-stores"),
        ("TRACKER_SLOT_REMOTE", "lore://example/swarog"),
    ];
    let config = SlotConfig::resolve(&Env::from_pairs(&full), &store).unwrap().unwrap();
    assert_eq!((config.limit, config.remote.as_str()), (3, "lore://example/swarog"));
    for (missing, expected_flag) in [(1, "--store"), (2, "--remote")] {
        let mut pairs = full.to_vec();
        pairs.remove(missing);
        let err = SlotConfig::resolve(&Env::from_pairs(&pairs), &store).unwrap_err();
        assert!(matches!(err, Fail::Usage(_)), "{err:?}");
        assert!(err.message().contains(expected_flag), "{}", err.message());
    }
    for (limit, ok) in [("0", false), ("17", false), ("x", false), ("16", true)] {
        let mut pairs = full.to_vec();
        pairs.push(("TRACKER_SLOT_LIMIT", limit));
        assert_eq!(
            SlotConfig::resolve(&Env::from_pairs(&pairs), &store).is_ok(),
            ok,
            "{limit}"
        );
    }

    store
        .save_settings(&crate::config::Settings {
            slots: Some(SlotSettings {
                root: Some("C:/cfg-work".into()),
                store: Some("C:/cfg-stores".into()),
                remote: Some("lore://cfg/swarog".into()),
                limit: Some(5),
                sweep: Some("cfg-sweep".into()),
            }),
            ..Default::default()
        })
        .unwrap();
    let from_cfg = SlotConfig::resolve(&Env::from_pairs(&[]), &store).unwrap().unwrap();
    assert_eq!(
        from_cfg,
        SlotConfig {
            root: PathBuf::from("C:/cfg-work"),
            store: PathBuf::from("C:/cfg-stores"),
            remote: "lore://cfg/swarog".into(),
            limit: 5,
        }
    );

    let partial_env = Env::from_pairs(&[("TRACKER_SLOT_STORE", "D:/env-stores"), ("TRACKER_SLOT_LIMIT", "7")]);
    let merged = SlotConfig::resolve(&partial_env, &store).unwrap().unwrap();
    assert_eq!(
        merged,
        SlotConfig {
            root: PathBuf::from("C:/cfg-work"),
            store: PathBuf::from("D:/env-stores"),
            remote: "lore://cfg/swarog".into(),
            limit: 7,
        }
    );

    store
        .save_settings(&crate::config::Settings {
            slots: Some(SlotSettings {
                root: Some("   ".into()),
                store: Some("C:/cfg-stores".into()),
                remote: Some("lore://cfg/swarog".into()),
                limit: Some(3),
                sweep: None,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(SlotConfig::resolve(&Env::from_pairs(&[]), &store).unwrap(), None);

    store
        .save_settings(&crate::config::Settings {
            slots: Some(SlotSettings {
                root: Some("C:/cfg-work".into()),
                store: Some("C:/cfg-stores".into()),
                remote: Some("lore://cfg/swarog".into()),
                limit: Some(17),
                sweep: None,
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(matches!(
        SlotConfig::resolve(&Env::from_pairs(&[]), &store),
        Err(Fail::Usage(_))
    ));
}

#[test]
fn slot_config_command_reads_writes_clears_and_validates() {
    let dir = TempDir::new();
    let env = dir.env();

    let (code, out, err) = cli(&env, &["--json", "slot", "config"]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["enabled"], false);
    assert_eq!(doc["root"], json!({ "value": null, "source": "-" }));
    assert_eq!(doc["limit"], json!({ "value": 3, "source": "default" }));

    let (code, out, err) = cli(&env, &["slot", "config"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("root    -"), "{out}");
    assert!(out.contains("limit   3  (default)"), "{out}");

    let (code, out, err) = cli(
        &env,
        &[
            "--json",
            "slot",
            "config",
            "--root",
            "  G:/lore-work  ",
            "--store",
            "G:/lore-stores",
            "--remote",
            "lore://example/swarog",
            "--limit",
            "6",
            "--sweep",
            "sweeper",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["enabled"], true);
    assert_eq!(doc["root"], json!({ "value": "G:/lore-work", "source": "config" }));
    assert_eq!(doc["limit"], json!({ "value": 6, "source": "config" }));
    assert_eq!(doc["sweep"], json!({ "value": "sweeper", "source": "config" }));

    let saved = dir.store().settings().unwrap().slots.unwrap();
    assert_eq!(saved.root.as_deref(), Some("G:/lore-work"));
    assert_eq!(saved.limit, Some(6));

    let (code, out, err) = cli(&env, &["--json", "slot", "config", "--limit", "8"]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["root"], json!({ "value": "G:/lore-work", "source": "config" }));
    assert_eq!(doc["limit"], json!({ "value": 8, "source": "config" }));

    let with_env = Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SLOT_LIMIT", "12"),
    ]);
    let (code, out, err) = cli(&with_env, &["slot", "config"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("root    G:/lore-work  (config)"), "{out}");
    assert!(out.contains("limit   12  (env)"), "{out}");

    let (code, out, err) = cli(
        &env,
        &["--json", "slot", "config", "--clear", "sweep", "--clear", "limit"],
    );
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["sweep"], json!({ "value": null, "source": "-" }));
    assert_eq!(doc["limit"], json!({ "value": 3, "source": "default" }));
    assert_eq!(doc["root"], json!({ "value": "G:/lore-work", "source": "config" }));

    let (code, out, err) = cli(&env, &["--json", "slot", "config", "--clear", "all"]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["enabled"], false);
    assert!(dir.store().settings().unwrap().slots.is_none());

    for bad in [
        &["slot", "config", "--root", "   "][..],
        &["slot", "config", "--store", ""],
        &["slot", "config", "--remote", "  "],
        &["slot", "config", "--sweep", ""],
        &["slot", "config", "--limit", "0"],
        &["slot", "config", "--limit", "17"],
        &["slot", "config", "--limit", "abc"],
        &["slot", "config", "--clear", "nope"],
        &["slot", "config", "--root", "G:/w", "--clear", "root"],
        &["slot", "config", "--root", "G:/w", "--clear", "all"],
        &["slot", "config", "extra"],
    ] {
        assert_eq!(cli(&env, bad).0, crate::EXIT_USAGE, "{bad:?}");
    }
}

#[test]
fn sweep_warns_without_panicking_when_config_json_is_corrupt() {
    let dir = TempDir::new();
    let store = dir.store();
    fs::write(dir.path.join("config.json"), "{not json").unwrap();
    let runner = Scripted::new(vec![]);
    let mut err = Vec::new();
    sweep(
        &Env::from_pairs(&[]),
        &store,
        &runner,
        &dir.path.join("slot-1"),
        &mut err,
    );
    let warning = String::from_utf8(err).unwrap();
    assert!(warning.contains("warning: cannot read slot sweep config"), "{warning}");
    assert!(runner.commands().is_empty());
}

#[test]
fn utc_writes_rfc3339_seconds() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(1_797_116_400), "2026-12-12T23:00:00Z");
    assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
}
