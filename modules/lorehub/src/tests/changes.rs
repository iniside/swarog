//! `lorehubapi::Changes`: whose token it takes, that an agent changes nothing, what it refuses before loreserver is
//! asked, how Lore's answers are named and where a new branch may start. On a real loreserver: `live_changes.rs`.

use super::activity::{parents, NoAgents};
use super::fake_lore::revision_item;
use super::merges::{merges, merges_with, silent, unix_ms, verifier, EXPIRED, OTHER_AUDIENCE, P1, P2, SERVICE};
use super::revisions::{chain, http_config, serve_fake, sig, REPO, ZERO};
use super::token_cache::{token, Mint};
use super::*;
use crate::changes::{change_refusal, create_outcome, was_head};
use crate::client::LoreClient;
use crate::merges::LorehubMerges;
use crate::token::TokenCache;
use base64::Engine;
use loreclient::{ChangeError, CreateError, Reason, Refusal};
use lorehubapi::{
    BuildChange, ChangeOutcome, ChangeRefusal, Changes, CreateBranch, CreateOutcome, CreateRefusal, FileAction,
    FileChange, FileRefusal, PushChange, PushOutcome, PushRefusal, RefusedFile, StoredContent, MAX_CHANGE_BYTES,
    MAX_CHANGE_FILES, MAX_CHANGE_PATH_BYTES, MAX_MERGE_MESSAGE_BYTES, MAX_STORED_BYTES, MAX_STORED_FILES,
    MAX_STORED_FILE_BYTES,
};
use tokio::time::Instant;

pub(super) fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(super) fn file(action: FileAction, path: &str, content: Option<&[u8]>) -> FileChange {
    FileChange {
        path: path.into(),
        action,
        content: content.map(base64),
        stored: None,
    }
}

/// A new file whose content is on loreserver already.
pub(super) fn stored(path: &str, size: u64) -> FileChange {
    FileChange {
        stored: Some(StoredContent {
            hash: "a".repeat(64),
            file: "b".repeat(32),
            size,
        }),
        ..file(FileAction::Add, path, None)
    }
}

fn create_as(person: &str, token: &str) -> CreateBranch {
    CreateBranch {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        branch: "3".repeat(32),
        name: "topic".into(),
        parent: "2".repeat(32),
        start: "a".repeat(64),
    }
}

fn build_as(person: &str, token: &str) -> BuildChange {
    BuildChange {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        branch: "3".repeat(32),
        head: "a".repeat(64),
        parent: None,
        message: "Edit a.txt".into(),
        files: vec![file(FileAction::Replace, "a.txt", Some(b"b\n"))],
    }
}

fn push_as(person: &str, token: &str) -> PushChange {
    PushChange {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        branch: "3".repeat(32),
        head: "a".repeat(64),
        revision: "b".repeat(64),
        start_by: unix_ms() + 1000,
    }
}

/// What every op answers, for the check that no token is in it. The create goes to a repository no other test opens.
pub(super) async fn every_call(merges: &LorehubMerges, person: &str, token: &str) -> String {
    let built = merges.build_change(build_as(person, token)).await;
    let suggested = merges
        .build_suggestion(super::suggestions::suggest_as(person, token))
        .await;
    let pushed = merges.push_change(push_as(person, token)).await;
    let create = merges.create_branch(create_as(person, token));
    let created = tokio::time::timeout(Duration::from_secs(2), create).await;
    format!("{built:?} {suggested:?} {pushed:?} {created:?}")
}

/// Asserts that every op is refused so, the create and the build under one name each.
async fn all_refused(
    merges: &LorehubMerges,
    token: &str,
    create: CreateRefusal,
    build: ChangeRefusal,
    push: PushRefusal,
) {
    assert_eq!(
        merges.create_branch(create_as("p1", token)).await.unwrap(),
        CreateOutcome::Refused(create)
    );
    assert_eq!(
        merges.build_change(build_as("p1", token)).await.unwrap(),
        ChangeOutcome::Refused(build)
    );
    assert_eq!(
        merges.push_change(push_as("p1", token)).await.unwrap(),
        PushOutcome::NotSent(push)
    );
}

#[tokio::test]
async fn only_the_persons_own_token_for_lore_changes_files() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let merges = merges(&url, verifier.clone(), Duration::from_secs(1));
    for token in [P2, OTHER_AUDIENCE, SERVICE, EXPIRED] {
        all_refused(
            &merges,
            token,
            CreateRefusal::TokenRefused,
            ChangeRefusal::TokenRefused,
            PushRefusal::TokenRefused,
        )
        .await;
    }
    verifier.down.store(true, Ordering::SeqCst);
    all_refused(
        &merges,
        P1,
        CreateRefusal::Unreachable,
        ChangeRefusal::Unreachable,
        PushRefusal::Unreachable,
    )
    .await;
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");

    verifier.down.store(false, Ordering::SeqCst);
    let built = merges.build_change(build_as("p1", P1)).await.unwrap();
    assert_eq!(built, ChangeOutcome::Refused(ChangeRefusal::TooSlow));
    assert!(taken.load(Ordering::SeqCst) > 0, "the right token was not used");
    let pushed = merges.push_change(push_as("p1", P1)).await.unwrap();
    assert_eq!(pushed, PushOutcome::NotSent(PushRefusal::TooLate));
}

#[tokio::test]
async fn an_agent_changes_nothing_and_neither_does_somebody_who_may_be_one() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let over = |agents| merges_with(&url, verifier.clone(), agents, "service", Duration::from_secs(1));
    let agent = over(parents(&[("p1", "p2")]));
    all_refused(
        &agent,
        P1,
        CreateRefusal::Agent,
        ChangeRefusal::Agent,
        PushRefusal::NotAllowed,
    )
    .await;
    let unread = over(Arc::new(NoAgents));
    all_refused(
        &unread,
        P1,
        CreateRefusal::Unreachable,
        ChangeRefusal::Unreachable,
        PushRefusal::Unreachable,
    )
    .await;
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0, "the token was used");
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");
}

#[tokio::test]
async fn a_malformed_field_is_invalid_before_the_token_is_checked() {
    let verifier = verifier();
    let merges = merges("http://127.0.0.1:1", verifier.clone(), Duration::from_secs(1));
    let creates: [fn(&mut CreateBranch); 7] = [
        |c| c.repository = "7".repeat(31),
        |c| c.token = String::new(),
        |c| c.branch = "TOPIC".into(),
        |c| c.name = String::new(),
        |c| c.name = "a\0b".into(),
        |c| c.parent = String::new(),
        |c| c.start = "A".repeat(64),
    ];
    for (at, change) in creates.iter().enumerate() {
        let mut create = create_as("p1", P1);
        change(&mut create);
        let e = merges.create_branch(create).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "create {at}: {e:?}");
    }
    let builds: [fn(&mut BuildChange); 15] = [
        |c| c.person = String::new(),
        |c| c.head = String::new(),
        |c| c.message = String::new(),
        |c| c.message = "a\0b".into(),
        |c| c.message = "m".repeat(MAX_MERGE_MESSAGE_BYTES + 1),
        |c| c.files = vec![],
        |c| c.files = vec![c.files[0].clone(); MAX_CHANGE_FILES + 1],
        |c| c.files[0].path = String::new(),
        |c| c.files[0].path = "p".repeat(MAX_CHANGE_PATH_BYTES + 1),
        |c| c.files[0].content = None,
        |c| c.files[0].content = Some("not base64!".into()),
        |c| c.files[0].action = FileAction::Delete,
        |c| c.files[0].stored = stored("a", 1).stored,
        |c| {
            c.files = vec![stored("a", 1)];
            c.files[0].stored.as_mut().unwrap().hash.pop();
        },
        |c| {
            c.files = vec![stored("a", 1)];
            c.files[0].action = FileAction::Delete;
        },
    ];
    for (at, change) in builds.iter().enumerate() {
        let mut build = build_as("p1", P1);
        change(&mut build);
        let e = merges.build_change(build).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "build {at}: {e:?}");
    }
    let mut push = push_as("p1", P1);
    push.revision = "b".repeat(63);
    assert_eq!(merges.push_change(push).await.unwrap_err().status, Status::Invalid);
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn contents_over_the_limit_are_refused_by_name_before_the_build() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let merges = merges(&url, verifier.clone(), Duration::from_secs(1));
    let of = |sizes: [usize; 2]| BuildChange {
        files: vec![
            file(FileAction::Add, "a.txt", Some(&vec![b'\n'; sizes[0]])),
            file(FileAction::Replace, "b.txt", Some(&vec![b'"'; sizes[1]])),
        ],
        ..build_as("p1", P1)
    };
    let too_large = ChangeOutcome::Refused(ChangeRefusal::TooLarge {
        limit: MAX_CHANGE_BYTES as u64,
    });
    let over = merges.build_change(of([MAX_CHANGE_BYTES, 1])).await.unwrap();
    assert_eq!(over, too_large);
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0);
    assert_eq!(taken.load(Ordering::SeqCst), 0);
    let at = merges.build_change(of([MAX_CHANGE_BYTES - 1, 1])).await.unwrap();
    assert_eq!(at, ChangeOutcome::Refused(ChangeRefusal::TooSlow));
}

#[tokio::test]
async fn stored_contents_over_a_limit_are_refused_by_path_before_the_build() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let merges = merges(&url, verifier.clone(), Duration::from_millis(100));
    let ask = async |sizes: &[u64]| {
        let mut files: Vec<FileChange> = (0..)
            .zip(sizes)
            .map(|(at, size)| stored(&format!("{at}"), *size))
            .collect();
        files.push(file(FileAction::Replace, "a.txt", Some(b"b\n")));
        files.push(file(FileAction::Delete, "b.txt", None));
        let change = BuildChange {
            files,
            ..build_as("p1", P1)
        };
        merges.build_change(change).await.unwrap()
    };
    let refused = |files: &[(&str, FileRefusal)]| {
        let files = files.iter().map(|(path, reason)| RefusedFile {
            path: (*path).into(),
            reason: *reason,
            at: None,
        });
        ChangeOutcome::Refused(ChangeRefusal::Files { files: files.collect() })
    };
    let (large, much) = (FileRefusal::TooLarge, FileRefusal::TooMuch);
    let full = MAX_STORED_FILE_BYTES;
    assert_eq!(
        ask(&[1, full + 1, 2, u64::MAX]).await,
        refused(&[("1", large), ("3", large)])
    );
    let fit = (MAX_STORED_BYTES / full) as usize;
    assert_eq!(
        ask(&[vec![full; fit], vec![0, 1]].concat()).await,
        refused(&[("6", much)])
    );
    assert_eq!(ask(&[1; MAX_STORED_FILES + 1]).await, refused(&[("20", much)]));
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0);
    assert_eq!(taken.load(Ordering::SeqCst), 0);

    let slow = ChangeOutcome::Refused(ChangeRefusal::TooSlow);
    assert_eq!(
        ask(&[MAX_STORED_BYTES / 20; MAX_STORED_FILES]).await,
        slow,
        "at the limits"
    );
    assert_eq!(ask(&vec![full; fit]).await, slow, "at the limits");
}

#[tokio::test]
async fn a_person_builds_one_change_at_a_time_and_a_caller_that_gives_up_frees_the_place() {
    let (url, taken) = silent().await;
    let merges = Arc::new(merges(&url, verifier(), Duration::from_secs(20)));
    let first = tokio::spawn({
        let merges = merges.clone();
        async move { merges.build_change(build_as("p1", P1)).await }
    });
    while taken.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let busy = merges.build_change(build_as("p1", P1)).await.unwrap();
    assert_eq!(busy, ChangeOutcome::Refused(ChangeRefusal::Busy));
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let again = tokio::time::timeout(Duration::from_millis(500), merges.build_change(build_as("p1", P1))).await;
    assert!(again.is_err(), "the place was kept: {again:?}");
}

/// Only a revision the branch had as its head is a start: not one of another branch, nor one a merge brought in.
#[tokio::test]
async fn a_start_is_a_revision_the_parent_had_as_its_head() {
    let line = chain(150);
    let side = revision_item(120, [sig(&line[100]), ZERO]);
    let merge = revision_item(150, [sig(&line[149]), sig(&side)]);
    let elsewhere = revision_item(121, [sig(&line[100]), ZERO]);
    let (fake, addr) = serve_fake().await;
    let known = [line.clone(), vec![side.clone(), merge.clone(), elsewhere.clone()]].concat();
    fake.state.lock().unwrap().revisions = known;
    let config = http_config(addr);
    let tokens = TokenCache::new(Mint::answering(vec![token("t1")]), &config);
    let lore = LoreClient::new(&config, Arc::new(tokens)).unwrap();
    let ask = |head: [u8; 32], revision: [u8; 32]| {
        let lore = &lore;
        async move { was_head(lore, &REPO, head, revision, Instant::now() + Duration::from_secs(20)).await }
    };
    let top = sig(&merge);
    assert_eq!(ask(top, top).await, Some(true));
    assert_eq!(ask(top, sig(&line[149])).await, Some(true));
    assert_eq!(ask(top, sig(&line[3])).await, Some(true), "on the second page");
    assert_eq!(ask(top, sig(&side)).await, Some(false), "merged in");
    assert_eq!(ask(top, sig(&elsewhere)).await, Some(false), "of another branch");
    fake.state.lock().unwrap().revisions.clear();
    assert_eq!(ask(top, sig(&line[3])).await, None, "not read");
}

#[test]
fn every_answer_to_a_create_has_its_name() {
    let text = || "text".to_owned();
    let down = || loreclient::Error::Unavailable(text());
    let created = loreclient::Branch {
        id: [1; 16],
        head: [2; 32],
    };
    let head = to_hex(&[2; 32]);
    assert_eq!(create_outcome(Ok(created)), CreateOutcome::Created { head });
    assert_eq!(
        create_outcome(Err(CreateError::Unanswered(down()))),
        CreateOutcome::Unanswered
    );
    for (answer, refusal) in [
        (CreateError::Invalid(text()), CreateRefusal::Name),
        (CreateError::NameTaken, CreateRefusal::NameTaken),
        (CreateError::IdTaken, CreateRefusal::IdTaken),
        (CreateError::Start(text()), CreateRefusal::Start),
        (CreateError::NotAllowed(text()), CreateRefusal::NotAllowed),
        (CreateError::Failed(down()), CreateRefusal::Unreachable),
        (
            CreateError::Failed(loreclient::Error::NotFound(text())),
            CreateRefusal::NotFound,
        ),
    ] {
        assert_eq!(create_outcome(Err(answer)), CreateOutcome::Refused(refusal));
    }
}

#[test]
fn every_refusal_of_a_change_has_its_name() {
    let text = || "text".to_owned();
    let failed = |e| ChangeError::Failed(e);
    for (answer, refusal) in [
        (ChangeError::NothingToChange, ChangeRefusal::NothingChanged),
        (ChangeError::Busy, ChangeRefusal::Busy),
        (ChangeError::TooSlow, ChangeRefusal::TooSlow),
        (failed(loreclient::Error::Refused(text())), ChangeRefusal::NotAllowed),
        (failed(loreclient::Error::NotFound(text())), ChangeRefusal::NotFound),
        (
            failed(loreclient::Error::Unavailable(text())),
            ChangeRefusal::Unreachable,
        ),
    ] {
        assert_eq!(change_refusal(answer), refusal);
    }
    let at = || "at".to_owned();
    let reasons = [
        (Reason::Name, FileRefusal::Name, None),
        (Reason::Windows(at()), FileRefusal::Windows, Some(at())),
        (Reason::Link, FileRefusal::Link, None),
        (Reason::Missing, FileRefusal::Missing, None),
        (Reason::Exists, FileRefusal::Exists, None),
        (Reason::OtherCase(at()), FileRefusal::OtherCase, Some(at())),
        (Reason::Folder, FileRefusal::Folder, None),
        (Reason::InsideFile(at()), FileRefusal::InsideFile, Some(at())),
        (Reason::Repeated, FileRefusal::Repeated, None),
        (Reason::Content, FileRefusal::Content, None),
        (Reason::FileId, FileRefusal::FileId, None),
        (Reason::NotStored, FileRefusal::NotStored, None),
        (Reason::Incomplete, FileRefusal::Incomplete, None),
        (Reason::OtherSize, FileRefusal::OtherSize, None),
        (Reason::Cut, FileRefusal::Cut, None),
    ];
    let mut refused = Vec::new();
    let mut files = Vec::new();
    for (lore, reason, at) in reasons {
        refused.push(Refusal {
            path: "a".into(),
            reason: lore,
        });
        files.push(RefusedFile {
            path: "a".into(),
            reason,
            at,
        });
    }
    let answer = change_refusal(ChangeError::Refused(refused));
    assert_eq!(answer, ChangeRefusal::Files { files });
}

#[tokio::test]
async fn a_peer_over_the_edge_gets_the_typed_answers() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    for reg in ctx.contributions(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    let server = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn opsapi::Caller> = Arc::new(edge::Client::dial(server.local_addr(), &ca).await.unwrap());
    let peer = Context::new();
    for factory in lorehubrpc::remote_factories() {
        factory(&peer, caller.clone());
    }
    let changes = peer
        .registry()
        .require::<dyn Changes>(lorehubapi::changes_rpc::REGISTRY_KEY);
    // The size is answered by lorehub itself, before anything it would need to be set up for.
    let mut large = build_as("p1", P1);
    large.files = vec![file(FileAction::Add, "a", Some(&vec![0; MAX_CHANGE_BYTES + 1]))];
    let refused = changes.build_change(large).await.unwrap();
    assert!(
        matches!(refused, ChangeOutcome::Refused(ChangeRefusal::TooLarge { .. })),
        "{refused:?}"
    );
    let mut create = create_as("p1", P1);
    create.token = "t".repeat(lorehubapi::MAX_REPOSITORY_TOKEN_BYTES + 1);
    let e = changes.create_branch(create).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let pushed = changes.push_change(push_as("p1", P1)).await.unwrap();
    assert!(
        matches!(pushed, PushOutcome::NotSent(PushRefusal::NotSetUp { .. })),
        "{pushed:?}"
    );
}
