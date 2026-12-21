//! Fixtures shared by the `step submit` test modules: the caller profile, scripted Lore and server answers and the `run` drivers.

use std::path::PathBuf;

use super::{commit_and_push, submit, Submitted};
use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::{write_json, Env, Settings};
use crate::step::GitLog;
use crate::step_start::Baseline;
use crate::test_support::{profile, stub, Scripted, Seen, TempDir};
use crate::{args, report, session, Ctx, Fail};

pub(super) const LIVE: &str = "2999-01-01T00:00:00Z";
pub(super) const AREA: &str = "a-portal";
pub(super) const OTHER_AREA: &str = "a-docs";
pub(super) const MR: &str = "7da470ed-6c6e-4c4a-a4fe-198dd6d5e39f";
pub(super) const BRANCH_ID: &str = "01a27bcc1e8f764995b33c17f20004a2";

pub(super) struct NoGit;

impl GitLog for NoGit {
    fn messages(&self, _: &str) -> Result<Vec<String>, Fail> {
        panic!("submit never reads the git log of an unmerged step")
    }
}

pub(super) fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

pub(super) fn caller() -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile("http://unused");
    me.lore_client_id = "lore-cli".into();
    store.save_profile("me", &me).unwrap();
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
    let lore = Tokens {
        access_token: "lore-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Lore, &lore).unwrap();
    let baseline = Baseline {
        task: "SWG-7".into(),
        baseline: vec!["notes.md".into(), "scratch/".into(), "x.pyc".into()],
        agent: "core-implementer".into(),
    };
    let stem = session::key(&env(&dir)).unwrap().stem();
    write_json(&store.step_path("me", &stem, "SWG-7"), &baseline).unwrap();
    dir
}

pub(super) fn env(dir: &TempDir) -> Env {
    Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
    ])
}

/// A file event of the scan: (path, action, from).
pub(super) fn scan(
    branch: &str,
    files: &[(&str, &str, &str)],
    local_ahead: bool,
    remote_branch: bool,
) -> (i32, String) {
    let mut lines = vec![json!({ "tagName": "repositoryStatusRevision", "data": {
        "branchName": branch, "isLocalAhead": i64::from(local_ahead), "remoteBranchExist": i64::from(remote_branch),
    }})];
    for (path, action, from) in files {
        lines.push(json!({ "tagName": "repositoryStatusFile", "data": {
            "path": path, "action": action, "type": "file", "flagStaged": false, "fromPath": from,
        }}));
    }
    lines.push(json!({ "tagName": "complete", "data": { "status": 0 } }));
    (0, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
}

pub(super) fn changed(files: &[(&str, &str, &str)]) -> (i32, String) {
    scan("swg-7", files, false, false)
}

pub(super) const WORK: &[(&str, &str, &str)] = &[
    ("portal/app.js", "modify", ""),
    ("docs/guide.md", "add", ""),
    ("notes.md", "add", ""),
    ("x.pyc", "add", ""),
];

pub(super) fn item(area: &str, requests: &[&str]) -> &'static str {
    let links: Vec<Value> = requests
        .iter()
        .map(|id| json!({ "kind": "implemented-by", "to_kind": "lore-review", "to": id }))
        .collect();
    leak(json!({
        "item": { "key": "SWG-7", "project": "p-1", "state": "in-progress", "claimed_by": "u-1", "claim_expires_at": LIVE, "area": area },
        "links": links,
    }))
}

pub(super) fn claims() -> &'static str {
    leak(json!({ "items": [{ "key": "SWG-7", "claim_expires_at": LIVE, "claim_model": "claude-x" }], "next": "" }))
}

pub(super) fn scope(mode: &str, portal: &[&str]) -> &'static str {
    leak(json!({
        "mode": { "mode": mode, "updated_by": "", "updated_at": "" },
        "areas": [
            { "area": OTHER_AREA, "name": "docs", "patterns": ["docs/**"] },
            { "area": AREA, "name": "portal", "patterns": portal },
        ],
    }))
}

pub(super) fn changes_requested(current: bool) -> &'static str {
    leak(json!({
        "merge_request": { "id": MR, "number": 9, "title": "t", "description": "Closes SWG-7", "source_branch": BRANCH_ID, "state": "open", "draft": 0 },
        "reviewers": [{ "handle": "reviewer #1", "state": "changes_requested", "reviewed_head": "aaaa", "current": current }],
        "merge_allowed": false,
        "comments": [],
        "next_cursor": "",
    }))
}

/// The answers before the scope read: the task, the claim check of `compute` and the caller's own claim.
pub(super) fn task(area: &str) -> Vec<(u16, &'static str)> {
    vec![(200, item(area, &[])), (200, claims()), (200, claims())]
}

pub(super) fn in_mode(mode: &str) -> Vec<(u16, &'static str)> {
    let mut http = task(AREA);
    http.push((200, scope(mode, &["portal/**"])));
    http
}

pub(super) fn ok() -> (i32, String) {
    (0, String::new())
}

pub(super) struct Ran {
    pub(super) code: i32,
    pub(super) out: String,
    pub(super) seen: Vec<Seen>,
    pub(super) commands: Vec<String>,
    pub(super) dirs: Vec<Option<PathBuf>>,
}

impl Ran {
    pub(super) fn document(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|err| panic!("{err}: {}", self.out))
    }

    pub(super) fn commit_message(&self) -> &str {
        let commit = self
            .commands
            .iter()
            .find(|command| command.starts_with("commit "))
            .expect("a commit");
        &commit["commit ".len()..]
    }
}

/// Runs the commit half alone and prints what it returned as a document.
pub(super) fn run(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_in(dir, flags, http, lore, false)
}

/// Runs the whole `step submit`: the commit half, the merge request half and the step event.
pub(super) fn run_full(dir: &TempDir, flags: &[&str], http: Vec<(u16, &'static str)>, lore: Vec<(i32, String)>) -> Ran {
    run_in(dir, flags, http, lore, true)
}

pub(super) fn document_of(done: &Submitted) -> Value {
    json!({
        "state": done.step.state.name(), "mode": done.mode, "changed": done.changed, "outside": done.outside,
        "extensions": done.extensions, "committed": done.committed, "pushed": done.pushed, "message": done.message, "desc": done.desc,
    })
}

pub(super) fn run_in(
    dir: &TempDir,
    flags: &[&str],
    http: Vec<(u16, &'static str)>,
    lore: Vec<(i32, String)>,
    full: bool,
) -> Ran {
    let (base, seen) = stub(http);
    let mut me = dir.store().profile("me").unwrap().unwrap();
    me.gateway = base;
    dir.store().save_profile("me", &me).unwrap();
    let mut argv: Vec<String> = vec!["--json".into(), "step".into(), "submit".into(), "SWG-7".into()];
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    let runner = Scripted::new(lore);
    let env = env(dir);
    let ctx = Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match args::parse(&argv) {
        Err(fail) => report(&fail, true, &mut out, &mut err),
        Ok(parsed) => {
            let words: Vec<&str> = parsed.words.iter().map(String::as_str).collect();
            let outcome = if full {
                submit(&ctx, &parsed, &words[2..], &mut out, &mut err, &runner, &NoGit)
            } else {
                commit_and_push(&ctx, &parsed, &words[2..], &runner, &NoGit)
                    .map(|done| out.extend(document_of(&done).to_string().bytes()))
            };
            match outcome {
                Ok(()) => 0,
                Err(fail) => report(&fail, true, &mut out, &mut err),
            }
        }
    };
    Ran {
        code,
        out: String::from_utf8(out).unwrap(),
        seen: seen.try_iter().collect(),
        commands: runner.commands(),
        dirs: runner.dirs(),
    }
}

pub(super) const M: [&str; 2] = ["-m", "feat(x): add x (plan step 5)"];

pub(super) fn committed(lore: (i32, String)) -> Vec<(i32, String)> {
    vec![lore, ok(), ok(), ok()]
}

pub(super) fn node(path: &str, kind: &str, staged: bool) -> Value {
    json!({ "tagName": "repositoryStatusFile", "data": { "path": path, "action": "add", "type": kind, "flagStaged": staged, "fromPath": "" } })
}

pub(super) fn scan_of(nodes: &[Value]) -> (i32, String) {
    let mut lines = vec![
        json!({ "tagName": "repositoryStatusRevision", "data": { "branchName": "swg-7", "isLocalAhead": 0, "remoteBranchExist": 0 } }),
    ];
    lines.extend(nodes.iter().cloned());
    lines.push(json!({ "tagName": "complete", "data": { "status": 0 } }));
    (0, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
}
