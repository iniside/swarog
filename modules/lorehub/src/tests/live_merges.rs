//! `lorehubapi::Merges` against a real loreserver, `#[ignore]`d as `live_lore.rs`: what a person's own
//! token may do there, each refusal lorehub names from loreserver's answers, a merge built and pushed,
//! and no token in a log at debug level.

use super::bridge_config::AUDIENCE;
use super::live_lore::{var, Live};
use super::merges::{merges, unix_ms, Recorder, Verifier};
use super::*;
use accountsapi::SubjectKind;
use lore_wire::lore::revision::v1::branch_get_request::Query;
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::BranchGetRequest;
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::{LockRequest, Resource, UnlockRequest};
use lorehubapi::{
    BuildMerge, BuildOutcome, BuildRefusal, BuildUpdate, MergeLock, Merges, PushMerge, PushOutcome, PushRefusal,
    PushUpdate, MERGE_BUILD_SECS,
};

const PATH: &str = "Content/Maps/a.umap";

/// The id and head of the live branch `name`, in hex.
pub(super) async fn branch(live: &Live, repository: &RepositoryId, name: &str) -> (String, String) {
    let by_name = BranchGetRequest {
        query: Some(Query::Name(name.into())),
    };
    let answer = RevisionServiceClient::new(live.channel.clone())
        .branch_get(live.request(by_name, Some(repository)))
        .await
        .unwrap();
    let found = answer.into_inner().branch.unwrap();
    (to_hex(&found.id), to_hex(&found.latest))
}

/// `merge-source` edits a map and `merge-target` a text since they parted (`loreserver.sh`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_a_merge_with_the_persons_token() {
    let live = Live::connect().await;
    let (writer, reader, foreign) = (
        var("LORE_TEST_WRITE_TOKEN"),
        var("LORE_TEST_READ_TOKEN"),
        var("LORE_TEST_FOREIGN_TOKEN"),
    );
    let recorder = Recorder::watching(&writer);
    Recorder::watching(&reader);
    Recorder::watching(&foreign);
    let verifier = Verifier::knowing(&[
        (&writer, SubjectKind::User, "writer", AUDIENCE),
        (&reader, SubjectKind::User, "reader", AUDIENCE),
        (&foreign, SubjectKind::User, "writer", AUDIENCE),
    ]);
    let merges = merges(&live.url, verifier, Duration::from_secs(MERGE_BUILD_SECS));
    let (repo, _) = live.repository().await;
    let (source, source_head) = branch(&live, &repo, "merge-source").await;
    let (target, target_head) = branch(&live, &repo, "merge-target").await;
    let build = |person: &str, token: &str| BuildMerge {
        repository: to_hex(&repo),
        person: person.into(),
        token: token.into(),
        source_branch: source.clone(),
        source_head: source_head.clone(),
        target_branch: target.clone(),
        message: "Merge merge-source: a title (#1)".into(),
        squash: false,
    };
    let refused = async |merge: BuildMerge| match merges.build_merge(merge).await.unwrap() {
        BuildOutcome::Refused(refusal) => refusal,
        built => panic!("{built:?}"),
    };

    assert_eq!(refused(build("reader", &reader)).await, BuildRefusal::NotAllowed);
    assert_eq!(refused(build("writer", &foreign)).await, BuildRefusal::NotAllowed);
    let mut merge = build("writer", &writer);
    merge.source_head = target_head.clone();
    let moved = BuildRefusal::SourceMoved {
        head: source_head.clone(),
    };
    assert_eq!(refused(merge).await, moved);
    let mut merge = build("writer", &writer);
    merge.target_branch = "9".repeat(32);
    assert_eq!(refused(merge).await, BuildRefusal::NotFound);

    let built = match merges.build_merge(build("writer", &writer)).await.unwrap() {
        BuildOutcome::Built(built) => built,
        refused => panic!("{refused:?}"),
    };
    assert_eq!((&built.target_head, built.squash), (&target_head, false));
    assert_eq!((built.paths.as_slice(), built.paths_total), (&[PATH.to_owned()][..], 1));
    assert_eq!(branch(&live, &repo, "merge-target").await.1, target_head);

    let push = |person: &str, token: &str| PushMerge {
        repository: to_hex(&repo),
        person: person.into(),
        token: token.into(),
        source_branch: source.clone(),
        target_branch: target.clone(),
        revision: built.revision.clone(),
        target_head: target_head.clone(),
        squash_of: None,
        start_by: unix_ms() + 20_000,
    };
    let pushed = async |push: PushMerge| merges.push_merge(push).await.unwrap();

    let mut squash = build("writer", &writer);
    squash.squash = true;
    let squash = match merges.build_merge(squash).await.unwrap() {
        BuildOutcome::Built(built) => built,
        refused => panic!("{refused:?}"),
    };
    assert!(squash.squash);
    assert_eq!((&squash.target_head, &squash.paths), (&target_head, &built.paths));
    // A squash passes for no merge and a merge for no squash.
    let mut other = push("writer", &writer);
    other.revision = squash.revision.clone();
    assert_eq!(pushed(other).await, PushOutcome::NotSent(PushRefusal::NotTheMerge));
    let mut other = push("writer", &writer);
    other.squash_of = Some(source_head.clone());
    assert_eq!(pushed(other).await, PushOutcome::NotSent(PushRefusal::NotTheMerge));
    let mut other = push("writer", &writer);
    other.target_head = source_head.clone();
    assert_eq!(pushed(other).await, PushOutcome::NotSent(PushRefusal::TargetMoved));
    let mut other = push("writer", &writer);
    other.revision = source_head.clone();
    assert_eq!(pushed(other).await, PushOutcome::NotSent(PushRefusal::NotTheMerge));
    assert_eq!(
        pushed(push("reader", &reader)).await,
        PushOutcome::Refused(PushRefusal::NotAllowed)
    );
    assert_eq!(
        pushed(push("writer", &foreign)).await,
        PushOutcome::NotSent(PushRefusal::NotAllowed)
    );

    let resource = Resource {
        branch: from_hex(&target).unwrap().to_vec().into(),
        hash: vec![6; 32].into(),
        description: PATH.into(),
    };
    let resources = vec![resource];
    let mut locks = LockServiceClient::new(live.channel.clone());
    let lock = LockRequest {
        resources: resources.clone(),
    };
    locks.lock(live.request(lock, Some(&repo))).await.unwrap();
    let locked = PushRefusal::Locked {
        locks: vec![MergeLock {
            path: PATH.into(),
            owner_id: "admin".into(),
            branch: target.clone(),
        }],
        total: 1,
    };
    assert_eq!(pushed(push("writer", &writer)).await, PushOutcome::NotSent(locked));
    locks
        .unlock(live.request(UnlockRequest { resources }, Some(&repo)))
        .await
        .unwrap();
    assert_eq!(branch(&live, &repo, "merge-target").await.1, target_head);

    let landed = PushOutcome::Landed { number: built.number };
    assert_eq!(pushed(push("writer", &writer)).await, landed);
    assert_eq!(branch(&live, &repo, "merge-target").await.1, built.revision);
    assert_eq!(pushed(push("writer", &writer)).await, landed, "the same push again");
    assert_eq!(refused(build("writer", &writer)).await, BuildRefusal::NothingToMerge);

    assert!(recorder.heard_the_transport(), "nothing of the transport was logged");
    assert_eq!(recorder.leaks(), Vec::<String>::new());
}

/// `update-source` is brought up to date from `update-target`, which edited a text since they parted.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_an_update_with_the_persons_token() {
    const CHANGED: &str = "Texts/one.txt";
    let live = Live::connect().await;
    let (writer, reader) = (var("LORE_TEST_WRITE_TOKEN"), var("LORE_TEST_READ_TOKEN"));
    let recorder = Recorder::watching(&writer);
    let verifier = Verifier::knowing(&[
        (&writer, SubjectKind::User, "writer", AUDIENCE),
        (&reader, SubjectKind::User, "reader", AUDIENCE),
    ]);
    let merges = merges(&live.url, verifier, Duration::from_secs(MERGE_BUILD_SECS));
    let (repo, _) = live.repository().await;
    let (topic, topic_head) = branch(&live, &repo, "update-source").await;
    let (main, main_head) = branch(&live, &repo, "update-target").await;
    let build = |person: &str, token: &str, head: &str| BuildUpdate {
        repository: to_hex(&repo),
        person: person.into(),
        token: token.into(),
        branch: topic.clone(),
        head: head.into(),
        from_branch: main.clone(),
        message: "Merge update-target into update-source".into(),
    };
    let refused = async |update: BuildUpdate| match merges.build_update(update).await.unwrap() {
        BuildOutcome::Refused(refusal) => refusal,
        built => panic!("{built:?}"),
    };
    assert_eq!(
        refused(build("reader", &reader, &topic_head)).await,
        BuildRefusal::NotAllowed
    );
    // The head the person saw is the one of the branch that moves, not of the one it takes from.
    let moved = BuildRefusal::SourceMoved {
        head: topic_head.clone(),
    };
    assert_eq!(refused(build("writer", &writer, &main_head)).await, moved);

    let built = match merges
        .build_update(build("writer", &writer, &topic_head))
        .await
        .unwrap()
    {
        BuildOutcome::Built(built) => built,
        refused => panic!("{refused:?}"),
    };
    assert_eq!((&built.target_head, built.squash), (&topic_head, false));
    assert_eq!(built.paths, [CHANGED]);

    let push = || PushUpdate {
        repository: to_hex(&repo),
        person: "writer".into(),
        token: writer.clone(),
        branch: topic.clone(),
        head: topic_head.clone(),
        revision: built.revision.clone(),
        start_by: unix_ms() + 20_000,
    };
    let pushed = async |push: PushUpdate| merges.push_update(push).await.unwrap();
    let mut stale = push();
    stale.head = main_head.clone();
    assert_eq!(pushed(stale).await, PushOutcome::NotSent(PushRefusal::TargetMoved));

    let resources = |branch: &str| {
        vec![Resource {
            branch: from_hex(branch).unwrap().to_vec().into(),
            hash: vec![7; 32].into(),
            description: CHANGED.into(),
        }]
    };
    let mut locks = LockServiceClient::new(live.channel.clone());
    for branch in [&main, &topic] {
        let lock = LockRequest {
            resources: resources(branch),
        };
        locks.lock(live.request(lock, Some(&repo))).await.unwrap();
    }
    let locked = PushRefusal::Locked {
        locks: vec![MergeLock {
            path: CHANGED.into(),
            owner_id: "admin".into(),
            branch: topic.clone(),
        }],
        total: 1,
    };
    assert_eq!(pushed(push()).await, PushOutcome::NotSent(locked));
    let unlock = UnlockRequest {
        resources: resources(&topic),
    };
    locks.unlock(live.request(unlock, Some(&repo))).await.unwrap();
    assert_eq!(branch(&live, &repo, "update-source").await.1, topic_head);

    // The lock on the branch it takes from is still held.
    let landed = PushOutcome::Landed { number: built.number };
    assert_eq!(pushed(push()).await, landed);
    assert_eq!(pushed(push()).await, landed, "the same push again");
    assert_eq!(branch(&live, &repo, "update-source").await.1, built.revision);
    assert_eq!(branch(&live, &repo, "update-target").await.1, main_head);
    assert_eq!(
        refused(build("writer", &writer, &built.revision)).await,
        BuildRefusal::NothingToMerge
    );
    assert_eq!(recorder.leaks(), Vec::<String>::new());
}
