use std::time::{Duration, Instant};

use super::*;
use crate::test_support::{profile, stub, TempDir};

const WAIT: Duration = Duration::from_secs(5);
const ROTATED: &str =
    r#"{"access_token":"access-2","token_type":"Bearer","expires_in":900,"refresh_token":"refresh-2"}"#;

fn setup(dir: &TempDir, base: &str, expires_at: u64) -> (Store, Profile) {
    let store = dir.store();
    let profile = profile(base);
    store.save_profile("me", &profile).unwrap();
    save(&store, "me", Slot::Main, &tokens("access-1", "refresh-1", expires_at)).unwrap();
    (store, profile)
}

fn tokens(access: &str, refresh: &str, expires_at: u64) -> Tokens {
    Tokens {
        access_token: access.into(),
        refresh_token: Some(refresh.into()),
        expires_at,
    }
}

fn write_lock(store: &Store, at: u64) {
    let path = store.lock_path("me");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, json!({ "pid": 1, "at": at, "nonce": "other" }).to_string()).unwrap();
}

#[test]
fn a_fresh_token_is_used_as_is() {
    let (base, seen) = stub(vec![(500, "not called")]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs() + 900);
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-1"
    );
    assert!(seen.try_recv().is_err());
}

#[test]
fn an_expiring_token_is_refreshed_and_the_rotation_written() {
    let (base, seen) = stub(vec![(200, ROTATED)]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs() + 10);
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-2"
    );

    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.line, "POST /accounts/oidc/token HTTP/1.1");
    let mut form: Vec<&str> = seen.body.split('&').collect();
    form.sort();
    assert_eq!(
        form,
        [
            "client_id=tracker-cli",
            "grant_type=refresh_token",
            "refresh_token=refresh-1"
        ]
    );

    let written = load(&store, "me", Slot::Main).unwrap().unwrap();
    assert_eq!(
        (written.access_token.as_str(), written.refresh_token.as_deref()),
        ("access-2", Some("refresh-2"))
    );
    assert!(written.expires_at >= now_secs() + 890);
    assert!(!store.lock_path("me").exists());
}

#[test]
fn a_held_lock_means_no_second_refresh() {
    let (base, seen) = stub(vec![(500, "not called")]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs().saturating_sub(5));
    write_lock(&store, now_secs());
    let holder = {
        let store = store.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            save(
                &store,
                "me",
                Slot::Main,
                &tokens("access-3", "refresh-3", now_secs() + 900),
            )
            .unwrap();
            fs::remove_file(store.lock_path("me")).unwrap();
        })
    };
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-3"
    );
    holder.join().unwrap();
    assert!(
        seen.try_recv().is_err(),
        "the waiter refreshed although the holder had rotated"
    );
    assert!(!store.lock_path("me").exists());
}

#[test]
fn a_stale_lock_is_taken_over() {
    let (base, seen) = stub(vec![(200, ROTATED)]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs().saturating_sub(5));
    write_lock(&store, now_secs() - STALE_LOCK_SECS - 30);
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-2"
    );
    assert_eq!(
        seen.recv_timeout(WAIT).unwrap().line,
        "POST /accounts/oidc/token HTTP/1.1"
    );
    assert!(!store.lock_path("me").exists());
}

#[test]
fn a_lost_refresh_answer_is_retried_at_once_with_the_same_token() {
    let (base, seen) = stub(vec![(0, ""), (200, ROTATED)]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs().saturating_sub(5));
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-2"
    );
    for _ in 0..2 {
        assert!(seen
            .recv_timeout(WAIT)
            .unwrap()
            .body
            .contains("refresh_token=refresh-1"));
    }
    let written = load(&store, "me", Slot::Main).unwrap().unwrap();
    assert_eq!(
        (written.access_token.as_str(), written.refresh_token.as_deref()),
        ("access-2", Some("refresh-2"))
    );
    assert!(!store.lock_path("me").exists());
}

#[test]
fn a_lock_from_the_future_fails_after_the_deadline_naming_the_lock() {
    let dir = TempDir::new();
    let store = dir.store();
    write_lock(&store, now_secs() + 3600);
    let path = store.lock_path("me");
    let started = Instant::now();
    let fail = Lock::acquire(&path, Duration::from_millis(300))
        .err()
        .expect("the lock was taken");
    assert!(started.elapsed() >= Duration::from_millis(300));
    let shown = path.display().to_string();
    assert!(
        matches!(&fail, Fail::Failed { status: None, message } if message.contains(&shown)),
        "{fail:?}"
    );
    assert!(path.exists(), "a waiter that gave up removed the holder's lock");
}

#[test]
fn a_refused_refresh_fails_and_keeps_the_tokens() {
    let (base, _seen) = stub(vec![(400, r#"{"error":"invalid_grant"}"#)]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs().saturating_sub(5));
    let fail = bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: Some(400), message } if message.contains("invalid_grant")),
        "{fail:?}"
    );
    assert_eq!(
        load(&store, "me", Slot::Main).unwrap().unwrap().access_token,
        "access-1"
    );
    assert!(!store.lock_path("me").exists());
}

#[test]
fn no_tokens_means_not_logged_in() {
    let dir = TempDir::new();
    let store = dir.store();
    let fail = bearer(
        &store,
        "me",
        Slot::Main,
        &profile("http://127.0.0.1:1"),
        &crate::http::client().unwrap(),
    )
    .unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: None, message } if message.contains("not logged in")),
        "{fail:?}"
    );
}

#[test]
fn the_lore_slot_refreshes_with_the_lore_client_id_and_leaves_the_main_slot() {
    let (base, seen) = stub(vec![(200, ROTATED)]);
    let dir = TempDir::new();
    let (store, mut profile) = setup(&dir, &base, now_secs() + 900);
    profile.lore_client_id = "c_lore".into();
    store.save_profile("me", &profile).unwrap();
    save(
        &store,
        "me",
        Slot::Lore,
        &tokens("lore-1", "lore-refresh-1", now_secs() + 10),
    )
    .unwrap();
    assert_eq!(
        bearer(&store, "me", Slot::Lore, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-2"
    );

    let mut form: Vec<String> = seen
        .recv_timeout(WAIT)
        .unwrap()
        .body
        .split('&')
        .map(str::to_string)
        .collect();
    form.sort();
    assert_eq!(
        form,
        [
            "client_id=c_lore",
            "grant_type=refresh_token",
            "refresh_token=lore-refresh-1"
        ]
    );
    assert_eq!(
        load(&store, "me", Slot::Lore)
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("refresh-2")
    );
    assert_eq!(
        load(&store, "me", Slot::Main).unwrap().unwrap().access_token,
        "access-1"
    );
    assert!(!store.lock_path("me").exists());
}

#[test]
fn the_main_slot_refreshes_with_the_client_id_when_a_lore_client_is_set() {
    let (base, seen) = stub(vec![(200, ROTATED)]);
    let dir = TempDir::new();
    let (store, mut profile) = setup(&dir, &base, now_secs() + 10);
    profile.lore_client_id = "c_lore".into();
    save(
        &store,
        "me",
        Slot::Lore,
        &tokens("lore-1", "lore-refresh-1", now_secs() + 900),
    )
    .unwrap();
    assert_eq!(
        bearer(&store, "me", Slot::Main, &profile, &crate::http::client().unwrap()).unwrap(),
        "access-2"
    );
    assert!(seen.recv_timeout(WAIT).unwrap().body.contains("client_id=tracker-cli"));
    assert_eq!(load(&store, "me", Slot::Lore).unwrap().unwrap().access_token, "lore-1");
}

#[test]
fn a_lore_slot_without_a_lore_client_fails_before_any_request() {
    let (base, seen) = stub(vec![(500, "not called")]);
    let dir = TempDir::new();
    let (store, profile) = setup(&dir, &base, now_secs() + 900);
    save(
        &store,
        "me",
        Slot::Lore,
        &tokens("lore-1", "lore-refresh-1", now_secs() + 10),
    )
    .unwrap();
    let fail = bearer(&store, "me", Slot::Lore, &profile, &crate::http::client().unwrap()).unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: None, message } if message.contains("no Lore client id")),
        "{fail:?}"
    );
    assert!(seen.try_recv().is_err());
    let fail = bearer(
        &dir.store(),
        "other",
        Slot::Lore,
        &profile,
        &crate::http::client().unwrap(),
    )
    .unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: None, message } if message.contains("no Lore session")),
        "{fail:?}"
    );
}
