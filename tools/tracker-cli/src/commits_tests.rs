use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PAGE: &str = r#"{"commits":[{"repository":"aa","signature":"0123456789abcdef0123","seen_at":"2026-12-13T10:00:00.000001Z","model":"opus","kind":"feat","task_key":"TRK-7","subject":"ship it","trailers":[],"metadata_read":true},{"repository":"aa","signature":"fedcba9876543210","seen_at":"2026-12-13T09:00:00Z","trailers":[],"metadata_read":false}],"next":"c2"}"#;

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut stored = profile(base);
    stored.project = Some("TRK".into());
    store.save_profile("me", &stored).unwrap();
    store
        .save_settings(&Settings {
            default_profile: Some("me".into()),
            ..Settings::default()
        })
        .unwrap();
    let tokens = Tokens {
        access_token: "access".into(),
        refresh_token: Some("refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    dir
}

#[test]
fn commits_sends_every_filter_and_prints_a_table_with_the_next_page_command() {
    let (base, seen) = stub(vec![(200, PAGE), (200, r#"{"commits":[],"next":""}"#)]);
    let dir = caller(&base);
    let argv = [
        "commits", "--model", "opus", "--agent", "core", "--kind", "feat", "--task", "TRK-7", "--item", "TRK-8",
        "--plan", "demo", "--by", "u-1", "--limit", "2",
    ];
    let (code, out, err) = run(&dir.env(), &argv);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim(),
        "0123456789ab  2026-12-13T10:00:00.000001Z  opus  feat  TRK-7  ship it\n\
         fedcba987654  2026-12-13T09:00:00Z  -  -  -  -\n\
         more: tracker commits --model opus --agent core --kind feat --task TRK-7 --item TRK-8 --plan demo --by u-1 --limit 2 --cursor c2"
    );
    let seen_one = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(seen_one.line, "POST /tracker/commits HTTP/1.1");
    let body: Value = serde_json::from_str(&seen_one.body).unwrap();
    let expected = json!({
        "project": "TRK", "pushed_by": "u-1", "model": "opus", "agent_type": "core", "kind": "feat", "task": "TRK-7",
        "item": "TRK-8", "repository": "", "plan": "demo", "cursor": "", "limit": 2,
    });
    assert_eq!(body, expected);
    let (code, out, _) = run(&dir.env(), &["--json", "commits", "--project", "OTH", "--cursor", "c2"]);
    assert_eq!(code, 0);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["commits"], json!([]));
    let body: Value = serde_json::from_str(&seen.recv_timeout(Duration::from_secs(5)).unwrap().body).unwrap();
    assert_eq!(
        (body["project"].clone(), body["cursor"].clone(), body["limit"].clone()),
        (json!("OTH"), json!("c2"), json!(0))
    );
}

#[test]
fn commits_shows_refusals_and_rejects_words() {
    let (base, _seen) = stub(vec![(404, "tracker: not found")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["commits"]);
    assert_eq!((code, err.trim()), (crate::EXIT_FAILED, "tracker: not found"));
    assert_eq!(run(&dir.env(), &["commits", "extra"]).0, crate::EXIT_USAGE);
    assert_eq!(run(&dir.env(), &["commits", "--state", "x"]).0, crate::EXIT_USAGE);
}
