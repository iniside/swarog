//! `lorehubapi::Changes` and `lorehub.commitChange` against a real loreserver, `#[ignore]`d as `live_lore.rs`: a branch
//! created and changed, each call repeated, each refusal lorehub names from loreserver's answers, and no token in a
//! log at debug level.

use super::bridge_config::{bridge_vars, config_of, AUDIENCE};
use super::changes::file;
use super::live_lore::{var, Live};
use super::members;
use super::merges::{merges_with, unix_ms, Recorder, Verifier};
use super::token_cache::{token, Mint};
use super::user::{as_user, insert_named};
use super::*;
use crate::bridge::Bridge;
use crate::merges::LorehubMerges;
use accountsapi::SubjectKind;
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::{LockRequest, Resource, UnlockRequest};
use lorehubapi::{
    BuildChange, ChangeOutcome, ChangeRefusal, Changes, CommitAnswer, CommitReason, CommitState, CreateBranch,
    CreateOutcome, CreateRefusal, FileAction, FileChange, FileRefusal, MergeLock, PushChange, PushOutcome, PushRefusal,
    User, CHANGE_BUILD_SECS, MAX_CHANGE_BYTES,
};

const TEXT: &str = "Texts/one.txt";

pub(super) fn changes(live: &Live) -> LorehubMerges {
    let (writer, reader, foreign) = (
        var("LORE_TEST_WRITE_TOKEN"),
        var("LORE_TEST_READ_TOKEN"),
        var("LORE_TEST_FOREIGN_TOKEN"),
    );
    let verifier = Verifier::knowing(&[
        (&writer, SubjectKind::User, "writer", AUDIENCE),
        (&reader, SubjectKind::User, "reader", AUDIENCE),
        (&foreign, SubjectKind::User, "writer", AUDIENCE),
    ]);
    let within = Duration::from_secs(CHANGE_BUILD_SECS);
    merges_with(&live.url, verifier, super::activity::parents(&[]), &live.admin, within)
}

/// The id of the live branch `name` and its head, in hex.
pub(super) async fn named(live: &Live, repo: &RepositoryId, name: &str) -> (String, String) {
    super::live_merges::branch(live, repo, name).await
}

pub(super) fn new_branch(repo: &RepositoryId, name: &str, parent: &str, start: &str) -> CreateBranch {
    CreateBranch {
        repository: to_hex(repo),
        person: "writer".into(),
        token: var("LORE_TEST_WRITE_TOKEN"),
        branch: to_hex(&rand::random::<[u8; 16]>()),
        name: name.into(),
        parent: parent.into(),
        start: start.into(),
    }
}

/// A lock of the admin on `path` of `branch`.
fn lock_on(branch: &str, path: &str) -> Vec<Resource> {
    vec![Resource {
        branch: from_hex(branch).unwrap().to_vec().into(),
        hash: vec![8; 32].into(),
        description: path.into(),
    }]
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_a_new_branch_with_a_change() {
    let live = Live::connect().await;
    let recorder = Recorder::watching(&var("LORE_TEST_WRITE_TOKEN"));
    Recorder::watching(&live.admin);
    let changes = changes(&live);
    let (repo, _) = live.repository().await;
    let (fork, fork_head) = named(&live, &repo, "fork").await;
    let create = async |branch: &CreateBranch| changes.create_branch(branch.clone()).await.unwrap();
    let refused = CreateOutcome::Refused;

    let topic = new_branch(&repo, "browser-topic", &fork, &fork_head);
    let other = CreateBranch {
        start: var("LORE_TEST_SOURCE"),
        ..topic.clone()
    };
    assert_eq!(
        create(&other).await,
        refused(CreateRefusal::StartNotOnParent),
        "a revision of another branch"
    );
    let mut denied = topic.clone();
    denied.token = var("LORE_TEST_FOREIGN_TOKEN");
    assert_eq!(create(&denied).await, refused(CreateRefusal::NotAllowed));
    denied.token = var("LORE_TEST_READ_TOKEN");
    assert_eq!(create(&denied).await, refused(CreateRefusal::TokenRefused));
    denied.person = "reader".into();
    assert_eq!(create(&denied).await, refused(CreateRefusal::NotAllowed));
    let as_id = new_branch(&repo, &"a".repeat(32), &fork, &fork_head);
    assert_eq!(create(&as_id).await, refused(CreateRefusal::Name));
    let nowhere = new_branch(&repo, "nowhere", &"9".repeat(32), &fork_head);
    assert_eq!(create(&nowhere).await, refused(CreateRefusal::NotFound));

    let created = |head: &str| CreateOutcome::Created { head: head.into() };
    assert_eq!(create(&topic).await, created(&fork_head));
    assert_eq!(create(&topic).await, created(&fork_head), "the same call again");
    let same_name = new_branch(&repo, "browser-topic", &fork, &fork_head);
    assert_eq!(create(&same_name).await, refused(CreateRefusal::NameTaken));
    let same_id = CreateBranch {
        name: "browser-other".into(),
        ..topic.clone()
    };
    assert_eq!(create(&same_id).await, refused(CreateRefusal::IdTaken));
    let (target, _) = named(&live, &repo, "target").await;
    let earlier = new_branch(&repo, "browser-earlier", &target, &var("LORE_TEST_TARGET"));
    assert_eq!(
        create(&earlier).await,
        created(&var("LORE_TEST_TARGET")),
        "an earlier head"
    );

    let build = |files: Vec<FileChange>| BuildChange {
        repository: to_hex(&repo),
        person: "writer".into(),
        token: var("LORE_TEST_WRITE_TOKEN"),
        branch: topic.branch.clone(),
        head: fork_head.clone(),
        parent: None,
        message: "Edit a text".into(),
        files,
    };
    let not_built = async |change: BuildChange| match changes.build_change(change).await.unwrap() {
        ChangeOutcome::Refused(refusal) => refusal,
        built => panic!("{built:?}"),
    };
    let edit = || vec![file(FileAction::Replace, TEXT, Some(b"in the browser\n"))];
    let mut change = build(edit());
    change.head = var("LORE_TEST_SOURCE");
    let moved = ChangeRefusal::HeadMoved {
        head: fork_head.clone(),
    };
    assert_eq!(not_built(change).await, moved);
    let mut change = build(edit());
    change.token = var("LORE_TEST_FOREIGN_TOKEN");
    assert_eq!(not_built(change).await, ChangeRefusal::NotAllowed);
    let same = vec![file(FileAction::Replace, TEXT, Some(b"base\n"))];
    assert_eq!(not_built(build(same)).await, ChangeRefusal::NothingChanged);
    for (reason, change) in [
        (FileRefusal::Missing, file(FileAction::Delete, "Texts/none.txt", None)),
        (FileRefusal::Exists, file(FileAction::Add, TEXT, Some(b"x"))),
        (
            FileRefusal::OtherCase,
            file(FileAction::Add, "Texts/ONE.txt", Some(b"x")),
        ),
        (FileRefusal::Folder, file(FileAction::Replace, "Texts", Some(b"x"))),
        (
            FileRefusal::InsideFile,
            file(FileAction::Add, "Texts/one.txt/a", Some(b"x")),
        ),
        (FileRefusal::Windows, file(FileAction::Add, "Texts/con.txt", Some(b"x"))),
        (FileRefusal::Name, file(FileAction::Add, "Texts//a.txt", Some(b"x"))),
    ] {
        let path = change.path.clone();
        match not_built(build(vec![change])).await {
            ChangeRefusal::Files { files } => {
                assert_eq!((files.len(), &files[0].path, files[0].reason), (1, &path, reason));
            }
            refusal => panic!("{path}: {refusal:?}"),
        }
    }

    let built = match changes.build_change(build(edit())).await.unwrap() {
        ChangeOutcome::Built(built) => built,
        refused => panic!("{refused:?}"),
    };
    assert_eq!(built.paths, [TEXT]);
    assert_eq!(create(&topic).await, created(&fork_head), "a build moves no branch");
    let push = || PushChange {
        repository: to_hex(&repo),
        person: "writer".into(),
        token: var("LORE_TEST_WRITE_TOKEN"),
        branch: topic.branch.clone(),
        head: fork_head.clone(),
        revision: built.revision.clone(),
        start_by: unix_ms() + 10_000,
    };
    let pushed = async |push: PushChange| changes.push_change(push).await.unwrap();
    let mut stale = push();
    stale.head = var("LORE_TEST_SOURCE");
    assert_eq!(pushed(stale).await, PushOutcome::NotSent(PushRefusal::TargetMoved));
    let mut denied = push();
    denied.person = "reader".into();
    denied.token = var("LORE_TEST_READ_TOKEN");
    assert_eq!(pushed(denied).await, PushOutcome::Refused(PushRefusal::NotAllowed));

    let mut locks = LockServiceClient::new(live.channel.clone());
    let resources = lock_on(&topic.branch, TEXT);
    let lock = LockRequest {
        resources: resources.clone(),
    };
    locks.lock(live.request(lock, Some(&repo))).await.unwrap();
    let locked = PushRefusal::Locked {
        locks: vec![MergeLock {
            path: TEXT.into(),
            owner_id: "admin".into(),
            branch: topic.branch.clone(),
        }],
        total: 1,
    };
    assert_eq!(pushed(push()).await, PushOutcome::NotSent(locked));
    let unlock = UnlockRequest { resources };
    locks.unlock(live.request(unlock, Some(&repo))).await.unwrap();

    let branch = from_hex(&topic.branch).unwrap();
    live.client().protect(&repo, &branch, true).await.unwrap();
    assert_eq!(pushed(push()).await, PushOutcome::Refused(PushRefusal::NotAllowed));
    live.client().protect(&repo, &branch, false).await.unwrap();

    let landed = PushOutcome::Landed { number: built.number };
    assert_eq!(pushed(push()).await, landed);
    assert_eq!(pushed(push()).await, landed, "the same push again");
    assert_eq!(
        create(&topic).await,
        created(&built.revision),
        "created before the push"
    );
    assert_eq!(named(&live, &repo, "fork").await.1, fork_head);

    assert!(recorder.heard_the_transport(), "nothing of the transport was logged");
    assert_eq!(recorder.leaks(), Vec::<String>::new());
}

/// Runs the CLI in the script's working copy, on the state the script gave it.
fn cli(args: &[&str]) {
    let dir = std::path::Path::new(&var("LORE_TEST_WORK")).join("repo");
    let ran = std::process::Command::new("lore").args(args).current_dir(dir).output();
    let ran = ran.expect("the lore CLI");
    assert!(ran.status.success(), "lore {args:?}: {ran:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_a_change_built_before_its_branch() {
    let live = Live::connect().await;
    let changes = changes(&live);
    let (repo, _) = live.repository().await;
    let (target, _) = named(&live, &repo, "target").await;
    // Not the parent's present head.
    let start = var("LORE_TEST_TARGET");
    let topic = new_branch(&repo, "browser-built", &target, &start);
    let on_new = BuildChange {
        repository: to_hex(&repo),
        person: "writer".into(),
        token: var("LORE_TEST_WRITE_TOKEN"),
        branch: topic.branch.clone(),
        head: start.clone(),
        parent: Some(target.clone()),
        message: "Edit a text".into(),
        files: vec![file(FileAction::Replace, TEXT, Some(b"before its branch\n"))],
    };
    let build = async |change: &BuildChange| changes.build_change(change.clone()).await.unwrap();
    let refused = ChangeOutcome::Refused;
    let mut other = on_new.clone();
    other.parent = None;
    assert_eq!(build(&other).await, refused(ChangeRefusal::NotFound), "no parent named");
    other.parent = Some("9".repeat(32));
    assert_eq!(
        build(&other).await,
        refused(ChangeRefusal::NotFound),
        "an unknown parent"
    );
    other.parent = Some(target.clone());
    other.head = var("LORE_TEST_SOURCE");
    assert_eq!(build(&other).await, refused(ChangeRefusal::StartNotOnParent));

    let ChangeOutcome::Built(built) = build(&on_new).await else {
        panic!("not built")
    };
    assert_eq!(built.paths, [TEXT]);
    // The build made no branch: the name and the id are still free.
    let created = |head: &str| CreateOutcome::Created { head: head.into() };
    let creating = changes.create_branch(topic.clone()).await.unwrap();
    assert_eq!(creating, created(&start));
    assert!(
        matches!(build(&on_new).await, ChangeOutcome::Built(_)),
        "a repeat after the create"
    );
    let push = PushChange {
        repository: to_hex(&repo),
        person: "writer".into(),
        token: var("LORE_TEST_WRITE_TOKEN"),
        branch: topic.branch.clone(),
        head: start.clone(),
        revision: built.revision.clone(),
        start_by: unix_ms() + 10_000,
    };
    let landed = PushOutcome::Landed { number: built.number };
    assert_eq!(changes.push_change(push).await.unwrap(), landed);
    let moved = ChangeRefusal::HeadMoved {
        head: built.revision.clone(),
    };
    assert_eq!(
        build(&on_new).await,
        refused(moved),
        "the parent does not excuse a moved head"
    );

    cli(&["branch", "switch", "browser-built"]);
    let text = std::path::Path::new(&var("LORE_TEST_WORK")).join("repo").join(TEXT);
    assert_eq!(std::fs::read(text).unwrap(), b"before its branch\n");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_a_commit_at_the_head_the_person_saw() {
    let live = Live::connect().await;
    let changes = Arc::new(changes(&live));
    let (repo, _) = live.repository().await;
    let (fork, fork_head) = named(&live, &repo, "fork").await;
    let topic = new_branch(&repo, "browser-commit", &fork, &fork_head);
    let made = changes.create_branch(topic.clone()).await.unwrap();
    assert!(matches!(made, CreateOutcome::Created { .. }), "{made:?}");

    let mut t = members::ops(&[("admin", "Ada#0001")]).await.expect("a test database");
    insert_named(&t.rows, &repo, "games/live-commit").await;
    t.authz.grant_on("writer", &repo, "developer");
    let config = config_of(&bridge_vars(&live.url)).unwrap().unwrap();
    t.user.bridge = Some(Arc::new(Bridge::new(config, Mint::answering(vec![token(&live.admin)]))));
    t.user.merges = changes;
    let commit = async |head: &str, files: Vec<FileChange>| -> CommitAnswer {
        let (repository, branch) = (to_hex(&repo), topic.branch.clone());
        let writer = var("LORE_TEST_WRITE_TOKEN");
        t.user
            .commit_change(
                as_user("writer"),
                repository,
                branch,
                head.into(),
                "Edit\r\n\r\nin the browser\r\n".into(),
                files,
                writer,
            )
            .await
            .unwrap()
    };
    let head_now = async || named(&live, &repo, "browser-commit").await.1;
    let edit = |text: &[u8]| vec![file(FileAction::Replace, TEXT, Some(text))];
    let why = |answer: &CommitAnswer| answer.refusal.as_ref().map(|refusal| refusal.reason);

    // As large as a change may be, of characters JSON escapes.
    let first = commit(&fork_head, edit(&vec![b'\n'; MAX_CHANGE_BYTES])).await;
    assert_eq!((first.state, why(&first)), (CommitState::Committed, None), "{first:?}");
    assert_eq!((&first.revision, &first.head), (&head_now().await, &first.revision));

    let twice = commit(&fork_head, edit(b"again\n")).await;
    assert_eq!(why(&twice), Some(CommitReason::HeadMoved));
    assert_eq!((&twice.head, head_now().await), (&first.head, first.head.clone()));

    let missing = commit(&first.head, vec![file(FileAction::Delete, "none.txt", None)]).await;
    assert_eq!(missing.refusal.unwrap().files[0].reason, FileRefusal::Missing);

    let mut locks = LockServiceClient::new(live.channel.clone());
    let resources = lock_on(&topic.branch, TEXT);
    let lock = LockRequest {
        resources: resources.clone(),
    };
    locks.lock(live.request(lock, Some(&repo))).await.unwrap();
    let locked = commit(&first.head, edit(b"locked\n")).await.refusal.unwrap();
    assert_eq!((locked.reason, locked.locks_total), (CommitReason::Locked, 1));
    let lock = &locked.locks[0];
    assert_eq!(
        (lock.path.as_str(), lock.owner_id.as_str(), lock.owner_handle.as_str()),
        (TEXT, "admin", "Ada#0001")
    );
    let unlock = UnlockRequest { resources };
    locks.unlock(live.request(unlock, Some(&repo))).await.unwrap();

    let branch = from_hex(&topic.branch).unwrap();
    live.client().protect(&repo, &branch, true).await.unwrap();
    let protected = commit(&first.head, edit(b"protected\n")).await;
    assert_eq!(why(&protected), Some(CommitReason::NotAllowed), "{protected:?}");
    live.client().protect(&repo, &branch, false).await.unwrap();
    assert_eq!(head_now().await, first.head);

    let last = commit(&first.head, edit(b"last\n")).await;
    assert_eq!((last.state, &last.head), (CommitState::Committed, &head_now().await));
}
