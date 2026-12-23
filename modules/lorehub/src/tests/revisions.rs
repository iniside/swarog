use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::{revision_item, signed, wire_branch, FakeLore};
use super::lore_client::grpc_timeout;
use super::token_cache::{token, Mint};
use super::*;
use crate::ancestry::{self, Budget, MAX_CALLS, MAX_WALK};
use crate::bridge::Bridge;
use crate::client::{LoreClient, Revision};
use crate::reconcile::{Branch, READ_DEADLINE};
use crate::revisions::LorehubRevisions;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::Repository as WireRepository;
use lore_wire::lore::model::v1::RevisionItem;
use lore_wire::lore::revision::v1::revision_list_request::Start;
use lorehubapi::{
    BranchHead, DefaultBranch, MergedHeads, MergedMatch, Revisions, MAX_CANDIDATES, NO_HEAD, UNKNOWN_BRANCH,
};
use opsapi::Status;
use tokio::time::Instant;

const REPO: RepositoryId = [7; 16];
const MAIN: [u8; 16] = [1; 16];
const GONE: [u8; 16] = [3; 16];
const EMPTY: [u8; 16] = [4; 16];
const ODD: [u8; 16] = [5; 16];
const BLANK: [u8; 16] = [6; 16];
const HEAD_A: [u8; 32] = [0xaa; 32];
const ZERO: [u8; 32] = [0; 32];

fn http_config(addr: std::net::SocketAddr) -> crate::bridge::BridgeConfig {
    config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap()
}

/// A fake accepting only `t1`, holding `main` at `HEAD_A`, a deleted branch, a branch with no
/// revision and two whose head is not a signature, one of them empty.
async fn serve_fake() -> (FakeLore, std::net::SocketAddr) {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let mut gone = wire_branch(&GONE, "gone", b"head-g");
        gone.branch.as_mut().unwrap().deleted = true;
        state.branches = vec![
            wire_branch(&MAIN, "main", &HEAD_A),
            gone,
            wire_branch(&EMPTY, "empty", &ZERO),
            wire_branch(&ODD, "odd", b"head-x"),
            wire_branch(&BLANK, "blank", b""),
        ];
        state.accept = Some("t1".into());
    }
    let addr = fake.serve(None).await;
    (fake, addr)
}

fn revisions_over(addr: Option<std::net::SocketAddr>) -> LorehubRevisions {
    let revisions = LorehubRevisions::default();
    let bridge = addr.map(|addr| Arc::new(Bridge::new(http_config(addr), Mint::answering(vec![token("t1")]))));
    revisions.wire(bridge).unwrap();
    revisions
}

#[tokio::test]
async fn branch_get_and_revision_list_carry_partition_bearer_and_deadline() {
    let (fake, addr) = serve_fake().await;
    let item = RevisionItem {
        number: 4,
        signature: b"sig-4".to_vec().into(),
        metadata: b"meta-4".to_vec().into(),
        state: b"state-4".to_vec().into(),
    };
    fake.state.lock().unwrap().revisions = vec![item];
    let config = http_config(addr);
    let lore = LoreClient::new(
        &config,
        Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config)),
    )
    .unwrap();

    let main = lore.branch_get(&REPO, &MAIN).await.unwrap();
    assert_eq!(
        main,
        Some(Branch {
            id: MAIN.to_vec(),
            name: "main".into(),
            head: HEAD_A.to_vec(),
            fork_point: None
        })
    );
    let page = lore.revision_list(&REPO, b"sig-4").await.unwrap();
    assert_eq!(
        page,
        Some(vec![Revision {
            signature: b"sig-4".to_vec(),
            metadata: b"meta-4".to_vec(),
            state: b"state-4".to_vec()
        }])
    );
    assert_eq!(
        lore.revision_list(&REPO, b"sig-5").await.unwrap(),
        None,
        "an unknown revision"
    );

    let starts: Vec<_> = [b"sig-4", b"sig-5"]
        .map(|anchor| Some(Start::Signature(anchor.to_vec().into())))
        .into();
    assert_eq!(fake.state.lock().unwrap().revision_starts, starts);
    let seen = fake.seen();
    assert_eq!(
        seen.iter().map(|s| s.method).collect::<Vec<_>>(),
        ["BranchGet", "RevisionList", "RevisionList"]
    );
    for call in seen {
        assert_eq!(call.partition.as_deref(), Some(&REPO[..]), "{}", call.method);
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"), "{}", call.method);
        let timeout = call
            .timeout
            .unwrap_or_else(|| panic!("{} carries no grpc-timeout", call.method));
        assert_eq!(grpc_timeout(&timeout), READ_DEADLINE, "{}", call.method);
    }
}

#[tokio::test]
async fn branch_head_answers_a_live_branch_and_not_found_otherwise() {
    let (_fake, addr) = serve_fake().await;
    let revisions = revisions_over(Some(addr));
    let repository = crate::service::to_hex(&REPO);

    let main = revisions
        .branch_head(repository.clone(), crate::service::to_hex(&MAIN))
        .await
        .unwrap();
    assert_eq!(
        main,
        BranchHead {
            name: "main".into(),
            head: crate::service::to_hex(&HEAD_A)
        }
    );
    let e = revisions
        .branch_head(repository.clone(), crate::service::to_hex(&EMPTY))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::NotFound, NO_HEAD),
        "an all-zero head is no head"
    );
    let e = revisions
        .branch_head(repository.clone(), crate::service::to_hex(&ODD))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Internal, "a head that is not 32 bytes: {e:?}");
    let e = revisions
        .branch_head(repository.clone(), crate::service::to_hex(&BLANK))
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        Status::Internal,
        "only 32 zero bytes is no head, an empty one is not: {e:?}"
    );
    for (branch, what) in [([9u8; 16], "an unknown branch"), (GONE, "a deleted branch")] {
        let e = revisions
            .branch_head(repository.clone(), crate::service::to_hex(&branch))
            .await
            .unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, UNKNOWN_BRANCH), "{what}");
    }
    let e = revisions
        .branch_head("7".repeat(31), crate::service::to_hex(&MAIN))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let e = revisions.branch_head(repository, "MAIN".into()).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
}

fn wire_repository(id: &[u8], default_branch_id: &[u8], default_branch_name: &str) -> WireRepository {
    WireRepository {
        id: id.to_vec().into(),
        name: "game".into(),
        default_branch_id: default_branch_id.to_vec().into(),
        default_branch_name: default_branch_name.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn default_branch_answers_the_repositorys_default_and_none_without_one() {
    let (fake, addr) = serve_fake().await;
    let (none, zero, odd) = ([8u8; 16], [10u8; 16], [11u8; 16]);
    fake.state.lock().unwrap().repositories = vec![
        wire_repository(&REPO, &MAIN, "main"),
        wire_repository(&none, b"", ""),
        wire_repository(&zero, &[0; 16], "main"),
        wire_repository(&odd, b"short", "main"),
    ];
    let revisions = revisions_over(Some(addr));
    let hex = crate::service::to_hex;

    let main = revisions.default_branch(hex(&REPO)).await.unwrap();
    assert_eq!(
        main,
        Some(DefaultBranch {
            branch: hex(&MAIN),
            name: "main".into()
        })
    );
    for (repository, what) in [
        (none, "no default branch id"),
        (zero, "an all-zero id"),
        ([12; 16], "an unknown repository"),
    ] {
        assert_eq!(
            revisions.default_branch(hex(&repository)).await.unwrap(),
            None,
            "{what}"
        );
    }
    let e = revisions.default_branch(hex(&odd)).await.unwrap_err();
    assert_eq!(
        e.status,
        Status::Internal,
        "a default branch id that is not 16 bytes: {e:?}"
    );
    let e = revisions.default_branch("7".repeat(31)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");

    let seen = fake.seen();
    let partitions: Vec<_> = seen.iter().map(|call| call.partition.clone()).collect();
    let asked = [REPO, none, zero, [12; 16], odd].map(|id| Some(id.to_vec()));
    assert_eq!(
        partitions, asked,
        "each call names its repository; the malformed id never reaches loreserver"
    );
    for call in seen {
        assert_eq!(call.method, "RepositoryGet");
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"));
        assert_eq!(
            grpc_timeout(call.timeout.as_deref().expect("a grpc-timeout")),
            READ_DEADLINE
        );
    }
}

#[tokio::test]
async fn a_refused_token_is_unavailable() {
    let (_fake, addr) = serve_fake().await;
    let revisions = LorehubRevisions::default();
    let bridge = Bridge::new(http_config(addr), Mint::answering(vec![token("t2"), token("t3")]));
    revisions.wire(Some(Arc::new(bridge))).unwrap();
    let e = revisions
        .branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
}

#[tokio::test]
async fn without_a_loreserver_both_answer_unavailable() {
    let revisions = revisions_over(None);
    let e = revisions
        .branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, crate::client::NO_LORESERVER)
    );
    let repository = crate::service::to_hex(&REPO);
    let e = revisions
        .merged_heads(repository.clone(), "ab".repeat(32), "cd".repeat(32), vec![])
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, crate::client::NO_LORESERVER)
    );
    let e = revisions.default_branch(repository).await.unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, crate::client::NO_LORESERVER)
    );
}

#[tokio::test]
async fn register_provides_revisions_under_its_key() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let revisions = ctx
        .registry()
        .require::<dyn Revisions>(lorehubapi::revisions_rpc::REGISTRY_KEY);
    let e = revisions
        .branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, crate::client::NO_LORESERVER),
        "no bridge configured"
    );
    let mut server = edge::Server::new();
    for reg in ctx.contributions(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    let methods = server.methods();
    for method in [
        "lorehub.branchHead",
        "lorehub.mergedHeads",
        "lorehub.defaultBranch",
        "lorehub.archiveBranch",
    ] {
        assert!(
            methods.iter().any(|m| m == method),
            "init serves {method} on the internal edge: {methods:?}"
        );
    }
}

fn hex(item: &RevisionItem) -> String {
    crate::service::to_hex(&item.signature)
}

fn sig(item: &RevisionItem) -> [u8; 32] {
    item.signature.as_ref().try_into().unwrap()
}

/// `Revisions` over a fake whose `RevisionList` knows `known` and puts `newer` on every page.
async fn history(known: Vec<RevisionItem>, newer: Vec<RevisionItem>) -> (FakeLore, LorehubRevisions) {
    let (fake, addr) = serve_fake().await;
    {
        let mut state = fake.state.lock().unwrap();
        state.revisions = known;
        state.newer = newer;
    }
    (fake, revisions_over(Some(addr)))
}

async fn merged_heads(
    revisions: &LorehubRevisions,
    head: &RevisionItem,
    stop_at: String,
    candidates: &[&RevisionItem],
) -> Result<MergedHeads, opsapi::Error> {
    let candidates = candidates.iter().map(|item| hex(item)).collect();
    revisions
        .merged_heads(crate::service::to_hex(&REPO), hex(head), stop_at, candidates)
        .await
}

fn found(expected: &[(&RevisionItem, &RevisionItem)], truncated: bool) -> MergedHeads {
    MergedHeads {
        merged: expected.iter().map(|(source, _)| hex(source)).collect(),
        matches: expected
            .iter()
            .map(|(source, merge)| MergedMatch {
                source_head: hex(source),
                merge_revision: hex(merge),
            })
            .collect(),
        truncated,
    }
}

#[tokio::test]
async fn a_client_merge_reaches_the_source_head_as_parent_one() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let m = revision_item(2, [sig(&t0), sig(&s1)]);
    let other = revision_item(3, [sig(&t0), ZERO]);
    let (_fake, revisions) = history(vec![t0.clone(), s1.clone(), m.clone(), other.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &m, hex(&t0), &[&s1, &other]).await.unwrap();
    assert_eq!(answer, found(&[(&s1, &m)], false));
}

#[tokio::test]
async fn a_server_fast_forward_merge_reaches_the_source_head_one_hop_away() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let t1 = revision_item(1, [sig(&t0), ZERO]);
    let s1 = revision_item(2, [sig(&t0), ZERO]);
    // The pushed merge revision, made against the older target head, wrapped by the server.
    let pushed = revision_item(3, [sig(&t0), sig(&s1)]);
    let wrapper = revision_item(4, [sig(&t1), sig(&pushed)]);
    let (_fake, revisions) = history(vec![t0, t1.clone(), s1.clone(), pushed, wrapper.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &wrapper, hex(&t1), &[&s1]).await.unwrap();
    assert_eq!(answer, found(&[(&s1, &wrapper)], false));
}

#[tokio::test]
async fn reversed_parents_walk_the_source_and_stop_at_stop_at_as_a_parent() {
    let before = revision_item(0, [ZERO, ZERO]);
    let t0 = revision_item(1, [sig(&before), ZERO]);
    let s0 = revision_item(2, [sig(&t0), ZERO]);
    let s1 = revision_item(3, [sig(&s0), ZERO]);
    // A merge with reversed parents: the source in `parent[0]`, the old target head in `parent[1]`.
    let m = revision_item(4, [sig(&s1), sig(&t0)]);
    let known = vec![before.clone(), t0.clone(), s0.clone(), s1.clone(), m.clone()];
    let (_fake, revisions) = history(known, vec![]).await;
    // `s0` is merged with `s1`; `before` is `stop_at`'s parent, reached only past it.
    let answer = merged_heads(&revisions, &m, hex(&t0), &[&s1, &s0, &before])
        .await
        .unwrap();
    assert_eq!(answer, found(&[(&s1, &s1), (&s0, &s0)], false));
}

#[tokio::test]
async fn a_source_merged_into_a_branch_merged_later_is_reached() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let x0 = revision_item(2, [sig(&t0), ZERO]);
    // S into X, then X moves on, then X into the target, which moves on too.
    let x1 = revision_item(3, [sig(&x0), sig(&s1)]);
    let x2 = revision_item(4, [sig(&x1), ZERO]);
    let x3 = revision_item(5, [sig(&x2), ZERO]);
    let m = revision_item(6, [sig(&t0), sig(&x3)]);
    let t1 = revision_item(7, [sig(&m), ZERO]);
    let other = revision_item(8, [sig(&t0), ZERO]);
    let known = vec![
        t0.clone(),
        s1.clone(),
        x0,
        x1,
        x2,
        x3.clone(),
        m.clone(),
        t1.clone(),
        other.clone(),
    ];
    let (_fake, revisions) = history(known, vec![]).await;
    let answer = merged_heads(&revisions, &t1, hex(&t0), &[&s1, &other, &x3])
        .await
        .unwrap();
    assert_eq!(answer, found(&[(&s1, &m), (&x3, &m)], false));
}

#[tokio::test]
async fn a_side_branch_forked_below_stop_at_ends_at_stop_at_history() {
    let r0 = revision_item(0, [ZERO, ZERO]);
    let r1 = revision_item(1, [sig(&r0), ZERO]);
    let r2 = revision_item(2, [sig(&r1), ZERO]);
    let base = revision_item(3, [sig(&r2), ZERO]);
    // A branch forked at `r1`, below `stop_at`, merged after it.
    let f = revision_item(4, [sig(&r1), ZERO]);
    let m = revision_item(5, [sig(&base), sig(&f)]);
    let known = vec![r0.clone(), r1, r2, base.clone(), f.clone(), m.clone()];
    let (fake, revisions) = history(known, vec![]).await;
    // `r0` is reached through `f` only if the walk goes on below `stop_at`'s history.
    let answer = merged_heads(&revisions, &m, hex(&base), &[&f, &r0]).await.unwrap();
    assert_eq!(answer, found(&[(&f, &m)], false));
    let starts = fake.state.lock().unwrap().revision_starts.len();
    assert_eq!(
        starts, 2,
        "head's page holds stop_at's history; f's side costs one call"
    );
}

#[tokio::test]
async fn a_plain_push_of_the_source_revision_is_reached_as_the_head() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let (_fake, revisions) = history(vec![t0.clone(), s1.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &s1, hex(&t0), &[&s1]).await.unwrap();
    assert_eq!(answer, found(&[(&s1, &s1)], false));
}

#[tokio::test]
async fn a_newer_revision_on_the_page_but_off_the_chain_is_not_tested() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let m1 = revision_item(2, [sig(&t0), sig(&s1)]);
    let s2 = revision_item(3, [sig(&s1), ZERO]);
    // Newer than the anchor `m1`: a later merge of `s2`, and `s2` itself.
    let m2 = revision_item(4, [sig(&m1), sig(&s2)]);
    let (_fake, revisions) = history(vec![t0.clone(), s1, m1.clone()], vec![m2, s2.clone()]).await;
    let answer = merged_heads(&revisions, &m1, hex(&t0), &[&s2]).await.unwrap();
    assert_eq!(answer, found(&[], false), "only s1 is merged into m1");
}

/// `count` revisions, each the `parent[0]` of the next, oldest first.
fn chain(count: u64) -> Vec<RevisionItem> {
    let mut chain: Vec<RevisionItem> = Vec::new();
    for number in 0..count {
        let parent = chain.last().map_or(ZERO, sig);
        chain.push(revision_item(number, [parent, ZERO]));
    }
    chain
}

#[tokio::test]
async fn no_match_walks_to_the_first_revision() {
    let history_of = chain(4);
    let elsewhere = revision_item(9, [sig(&history_of[0]), ZERO]);
    let (fake, revisions) = history(history_of.clone(), vec![]).await;
    let answer = merged_heads(&revisions, &history_of[3], "0".repeat(64), &[&elsewhere])
        .await
        .unwrap();
    assert_eq!(answer, found(&[], false));
    assert_eq!(
        fake.state.lock().unwrap().revision_starts.len(),
        2,
        "one page holds the whole chain; the other call finds no such candidate"
    );
}

#[tokio::test]
async fn the_walk_stops_at_stop_at() {
    let c = chain(4);
    let (_fake, revisions) = history(c.clone(), vec![]).await;
    let answer = merged_heads(&revisions, &c[3], hex(&c[2]), &[&c[1], &c[0], &c[2]])
        .await
        .unwrap();
    assert_eq!(
        answer,
        found(&[(&c[2], &c[2])], false),
        "nothing below stop_at is tested"
    );
    let answer = merged_heads(&revisions, &c[3], "0".repeat(64), &[&c[0]]).await.unwrap();
    assert_eq!(
        answer,
        found(&[(&c[0], &c[0])], false),
        "an all-zero stop_at walks to the first revision"
    );
}

#[tokio::test]
async fn the_walk_answers_truncated_after_max_walk_revisions() {
    let walk = crate::ancestry::MAX_WALK as u64;
    let long = chain(walk + 2);
    let (fake, revisions) = history(long.clone(), vec![]).await;
    let head = long.last().unwrap();
    let answer = merged_heads(&revisions, head, "0".repeat(64), &[&long[0], &long[1]])
        .await
        .unwrap();
    assert_eq!(
        answer,
        found(&[(&long[1], &long[1])], true),
        "the {walk}th revision's parent is tested, the first is past it"
    );
    assert!(
        fake.state.lock().unwrap().revision_starts.len() > 1,
        "the walk reads page after page"
    );

    // A candidate outside the history keeps the walk going: it spends exactly the budget and
    // finds the queue empty.
    let exact = chain(walk);
    let elsewhere = revision_item(9999, [ZERO, ZERO]);
    let (_fake, revisions) = history(exact.clone(), vec![]).await;
    let answer = merged_heads(
        &revisions,
        exact.last().unwrap(),
        "0".repeat(64),
        &[&exact[0], &elsewhere],
    )
    .await
    .unwrap();
    assert_eq!(
        answer,
        found(&[(&exact[0], &exact[0])], false),
        "a history of exactly {walk} revisions is whole"
    );
}

#[tokio::test]
async fn one_candidate_is_looked_for_far_below_the_head() {
    let count = crate::ancestry::MAX_CALLS as u64 + 10;
    let (known, merge_commits, branches) = merges(count);
    let (_fake, revisions) = history(known, vec![]).await;
    let head = merge_commits.last().unwrap();
    let whole = || "0".repeat(64);
    let answer = merged_heads(&revisions, head, whole(), &[&merge_commits[0]])
        .await
        .unwrap();
    assert_eq!(answer, found(&[(&merge_commits[0], &merge_commits[0])], false));
    let elsewhere = revision_item(1, [ZERO, ZERO]);
    let answer = merged_heads(&revisions, head, whole(), &[&elsewhere]).await.unwrap();
    assert_eq!(answer, found(&[], false), "read to the end, {count} merges on");
    let answer = merged_heads(&revisions, head, whole(), &[&elsewhere, &branches[0]])
        .await
        .unwrap();
    assert!(answer.truncated, "two candidates share the budget of a push");
}

#[tokio::test]
async fn more_than_max_candidates_or_a_malformed_revision_is_invalid() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let (fake, revisions) = history(vec![t0.clone()], vec![]).await;
    let many = vec![&t0; MAX_CANDIDATES + 1];
    let e = merged_heads(&revisions, &t0, hex(&t0), &many).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let answer = merged_heads(&revisions, &t0, hex(&t0), &vec![&t0; MAX_CANDIDATES])
        .await
        .unwrap();
    assert_eq!(answer.merged.len(), MAX_CANDIDATES);
    let repository = crate::service::to_hex(&REPO);
    let malformed = [
        ("AB".repeat(32), hex(&t0), hex(&t0)),
        (hex(&t0), "ab".into(), hex(&t0)),
        (hex(&t0), hex(&t0), "x".into()),
    ];
    for (head, stop_at, candidate) in malformed {
        let e = revisions
            .merged_heads(repository.clone(), head, stop_at, vec![candidate])
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{e:?}");
    }
    // The valid call's candidates are all its head, reached before any page is read.
    assert!(
        fake.state.lock().unwrap().revision_starts.is_empty(),
        "an invalid call reads no page"
    );
}

#[tokio::test]
async fn a_state_that_does_not_check_out_is_internal() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let good = revision_item(1, [sig(&t0), ZERO]).state.to_vec();
    let short = signed(2, good[..good.len() - 1].to_vec());
    let mut magic = good.clone();
    magic[0] ^= 1;
    let magic = signed(3, magic);
    let mut format = good.clone();
    format[4..8].copy_from_slice(&9u32.to_le_bytes());
    let format = signed(4, format);
    let mut forged = revision_item(5, [sig(&t0), ZERO]);
    forged.signature = vec![0x5a; 32].into();
    let unknown = revision_item(6, [sig(&t0), ZERO]);
    let known = vec![t0.clone(), short.clone(), magic.clone(), format.clone(), forged.clone()];
    let (_fake, revisions) = history(known, vec![]).await;
    let bad = [
        (&short, "length"),
        (&magic, "magic"),
        (&format, "format"),
        (&forged, "hash"),
        (&unknown, "unknown"),
    ];
    for (head, what) in bad {
        let e = merged_heads(&revisions, head, hex(&t0), &[&t0]).await.unwrap_err();
        assert_eq!(e.status, Status::Internal, "{what}: {e:?}");
        assert!(e.msg.contains(&hex(head)), "{what} names the revision: {e:?}");
    }
    // A bad state behind a merge fails the walk too, never answering without the candidate.
    let hopped = revision_item(7, [sig(&t0), sig(&forged)]);
    let (_fake, revisions) = history(vec![t0.clone(), forged.clone(), hopped.clone()], vec![]).await;
    let e = merged_heads(&revisions, &hopped, hex(&t0), &[&unknown])
        .await
        .unwrap_err();
    assert!(e.status == Status::Internal && e.msg.contains(&hex(&forged)), "{e:?}");
}

/// A client of a fake whose `RevisionList` knows `known`.
async fn history_client(known: Vec<RevisionItem>) -> (FakeLore, LoreClient) {
    let (fake, addr) = serve_fake().await;
    fake.state.lock().unwrap().revisions = known;
    let config = http_config(addr);
    let lore = LoreClient::new(
        &config,
        Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config)),
    )
    .unwrap();
    (fake, lore)
}

fn budget(revisions: usize, calls: usize) -> Budget {
    Budget {
        revisions,
        calls,
        deadline: Instant::now() + std::time::Duration::from_secs(3600),
    }
}

/// `count` branches off `t0`, each merged in turn into the target: the target's own page holds
/// none of them, so each costs a call. Returns every revision, the merge commits and the branches.
fn merges(count: u64) -> (Vec<RevisionItem>, Vec<RevisionItem>, Vec<RevisionItem>) {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let mut known = vec![t0.clone()];
    let mut branches = Vec::new();
    let mut merge_commits = Vec::new();
    let mut head = t0.clone();
    for i in 0..count {
        let branch = revision_item(100 + i, [sig(&t0), ZERO]);
        head = revision_item(200 + i, [sig(&head), sig(&branch)]);
        known.extend([branch.clone(), head.clone()]);
        branches.push(branch);
        merge_commits.push(head.clone());
    }
    (known, merge_commits, branches)
}

/// Whether a history holds one revision is decided by what is newer than it, however long the history is.
#[tokio::test]
async fn one_candidate_is_decided_above_its_number() {
    let line = chain(MAX_WALK as u64 + 100);
    let head = line.last().unwrap();
    let at = line.len() - 10;
    // Forked from the line ten revisions back, and a side merged into it since.
    let fork = revision_item(at as u64 + 1, [sig(&line[at - 1]), ZERO]);
    let side = revision_item(at as u64 + 1, [sig(&line[at - 1]), sig(&line[at - 2])]);
    let merge = revision_item(line.len() as u64 + 1, [sig(head), sig(&side)]);
    let mut known = line.clone();
    known.extend([fork.clone(), side.clone(), merge.clone()]);
    let (fake, lore) = history_client(known).await;
    let ask = |of: [u8; 32]| {
        let wanted = [of];
        let (lore, top) = (&lore, sig(&merge));
        async move {
            ancestry::merged(lore, &REPO, top, ZERO, &wanted, budget(20, 3))
                .await
                .unwrap()
        }
    };

    assert_eq!(
        ask(sig(&fork)).await,
        (vec![None], false),
        "not held, and not truncated"
    );
    assert_eq!(fake.state.lock().unwrap().revision_starts.len(), 3);
    assert_eq!(ask(sig(&line[at])).await, (vec![Some(sig(&line[at]))], false));
    assert_eq!(
        ask(sig(&side)).await,
        (vec![Some(sig(&merge))], false),
        "through a merge parent"
    );
    assert_eq!(
        ask(sig(&line[0])).await,
        (vec![None], true),
        "an old revision still takes the walk down to it"
    );
}

#[tokio::test]
async fn the_walk_answers_truncated_when_its_calls_are_spent() {
    let (known, merge_commits, branches) = merges(3);
    let head = merge_commits.last().unwrap();
    let (fake, lore) = history_client(known).await;
    let wanted: Vec<[u8; 32]> = branches.iter().map(sig).collect();
    // Phase 1 reads head's page; Phase 2 walks oldest-merge-first, so two calls read head's page
    // and the first branch's, leaving the second reached and the third unvisited.
    let answer = ancestry::merged(&lore, &REPO, sig(head), ZERO, &wanted, budget(MAX_WALK, 2))
        .await
        .unwrap();
    assert_eq!(
        answer,
        (
            vec![Some(sig(&merge_commits[0])), Some(sig(&merge_commits[1])), None],
            true
        ),
        "the second branch is reached, not read"
    );
    assert_eq!(fake.state.lock().unwrap().revision_starts.len(), 2);

    let answer = ancestry::merged(&lore, &REPO, sig(head), ZERO, &wanted, budget(MAX_WALK, 4))
        .await
        .unwrap();
    let expected: Vec<Option<[u8; 32]>> = merge_commits.iter().map(|m| Some(sig(m))).collect();
    assert_eq!(answer, (expected, false), "three calls reach every branch");
    assert_eq!(fake.state.lock().unwrap().revision_starts.len(), 2 + 3);
}

#[tokio::test]
async fn the_walk_answers_truncated_when_its_revisions_are_spent() {
    let c = chain(4);
    let (_fake, lore) = history_client(c.clone()).await;
    let wanted = [sig(&c[0]), sig(&c[1])];
    let answer = ancestry::merged(&lore, &REPO, sig(&c[3]), ZERO, &wanted, budget(2, MAX_CALLS))
        .await
        .unwrap();
    assert_eq!(
        answer,
        (vec![None, Some(sig(&c[1]))], true),
        "c[1] is reached as the parent of the second walked"
    );
    let answer = ancestry::merged(&lore, &REPO, sig(&c[3]), ZERO, &wanted, budget(4, MAX_CALLS))
        .await
        .unwrap();
    assert_eq!(answer, (vec![Some(sig(&c[0])), Some(sig(&c[1]))], false));
}

#[tokio::test]
async fn the_walk_is_unavailable_past_its_deadline() {
    let c = chain(2);
    let (_fake, lore) = history_client(c.clone()).await;
    // A deadline already passed gives up the first call: no page answers before it.
    let spent = Budget {
        revisions: MAX_WALK,
        calls: MAX_CALLS,
        deadline: Instant::now(),
    };
    let e = ancestry::merged(&lore, &REPO, sig(&c[1]), ZERO, &[sig(&c[0])], spent)
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        Status::Unavailable,
        "a slow loreserver is retried, not a size limit: {e:?}"
    );
    assert!(
        e.msg.contains("ancestry walk ran past its"),
        "the walk's own deadline, not a call error: {e:?}"
    );
    let answer = ancestry::merged(&lore, &REPO, sig(&c[1]), ZERO, &[sig(&c[0])], Budget::per_request())
        .await
        .unwrap();
    assert_eq!(answer, (vec![Some(sig(&c[0]))], false));
}

#[tokio::test]
async fn merged_heads_reports_exact_merge_revisions_across_topologies() {
    // (a) fast-forward: commits on first-parent line record themselves as merge_revision
    let t0 = revision_item(0, [ZERO, ZERO]);
    let ff1 = revision_item(1, [sig(&t0), ZERO]);
    let ff2 = revision_item(2, [sig(&ff1), ZERO]);
    let (_fake, revisions) = history(vec![t0.clone(), ff1.clone(), ff2.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &ff2, hex(&t0), &[&ff1, &ff2]).await.unwrap();
    assert_eq!(answer, found(&[(&ff1, &ff1), (&ff2, &ff2)], false));

    // (c) multi-commit push where head is above the merge commit
    let s1 = revision_item(3, [sig(&t0), ZERO]);
    let m_push = revision_item(4, [sig(&t0), sig(&s1)]);
    let above1 = revision_item(5, [sig(&m_push), ZERO]);
    let head = revision_item(6, [sig(&above1), ZERO]);
    let (_fake, revisions) = history(
        vec![t0.clone(), s1.clone(), m_push.clone(), above1, head.clone()],
        vec![],
    )
    .await;
    let answer = merged_heads(&revisions, &head, hex(&t0), &[&s1]).await.unwrap();
    assert_eq!(answer, found(&[(&s1, &m_push)], false));

    // (d) M2 -> B -> A -> C0 with M2's parent[1] = F2 -> C0 and earlier merge M0 below C0
    let base = revision_item(10, [ZERO, ZERO]);
    let f0 = revision_item(11, [sig(&base), ZERO]);
    let m0 = revision_item(12, [sig(&base), sig(&f0)]);
    let c0 = revision_item(13, [sig(&m0), ZERO]);
    let a = revision_item(14, [sig(&c0), ZERO]);
    let b = revision_item(15, [sig(&a), ZERO]);
    let f2 = revision_item(16, [sig(&c0), ZERO]);
    let m2 = revision_item(17, [sig(&b), sig(&f2)]);
    let known = vec![
        base.clone(),
        f0.clone(),
        m0.clone(),
        c0.clone(),
        a,
        b,
        f2.clone(),
        m2.clone(),
    ];
    let (_fake, revisions) = history(known, vec![]).await;
    let answer = merged_heads(&revisions, &m2, hex(&base), &[&c0, &f2, &f0])
        .await
        .unwrap();
    assert_eq!(answer, found(&[(&c0, &c0), (&f2, &m2), (&f0, &m0)], false));

    // (e) F2 branching from an earlier feature F1 merged at M1 before M2
    let c0 = revision_item(20, [ZERO, ZERO]);
    let f1 = revision_item(21, [sig(&c0), ZERO]);
    let m1 = revision_item(22, [sig(&c0), sig(&f1)]);
    let f2 = revision_item(23, [sig(&f1), ZERO]);
    let m2 = revision_item(24, [sig(&m1), sig(&f2)]);
    let known = vec![c0.clone(), f1.clone(), m1.clone(), f2.clone(), m2.clone()];
    let (_fake, revisions) = history(known, vec![]).await;
    let answer = merged_heads(&revisions, &m2, hex(&c0), &[&f1, &f2]).await.unwrap();
    assert_eq!(answer, found(&[(&f1, &m1), (&f2, &m2)], false));
}

/// `ancestry::first_parent_line` over [`history_client`]'s fake, with `budget` spent as it goes.
async fn line_of(
    lore: &LoreClient,
    head: &RevisionItem,
    stop_at: [u8; 32],
    max: usize,
    budget: &mut Budget,
) -> (Vec<[u8; 32]>, bool) {
    let (line, truncated) = ancestry::first_parent_line(lore, &REPO, sig(head), stop_at, max, budget).await;
    (
        line.iter()
            .map(|revision| <[u8; 32]>::try_from(revision.signature.as_slice()).unwrap())
            .collect(),
        truncated,
    )
}

#[tokio::test]
async fn the_first_parent_line_never_walks_a_merged_parent_or_a_page_item() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let s2 = revision_item(2, [sig(&s1), ZERO]);
    let m = revision_item(3, [sig(&t0), sig(&s2)]);
    let mut n = revision_item(4, [sig(&m), ZERO]);
    n.metadata = b"meta-n".to_vec().into();
    let newer = revision_item(5, [sig(&n), ZERO]);
    let (fake, lore) = history_client(vec![t0.clone(), s1.clone(), s2.clone(), m.clone(), n.clone()]).await;
    // Every page starts with a revision above the head, which the walk must not take for the line.
    fake.state.lock().unwrap().newer = vec![newer.clone(), s2.clone()];
    let mut spent = budget(MAX_WALK, MAX_CALLS);
    let (line, truncated) = ancestry::first_parent_line(&lore, &REPO, sig(&n), ZERO, MAX_WALK, &mut spent).await;
    let signatures: Vec<[u8; 32]> = line
        .iter()
        .map(|r| r.signature.as_slice().try_into().unwrap())
        .collect();
    assert_eq!(
        (signatures, truncated),
        (vec![sig(&n), sig(&m), sig(&t0)], false),
        "the merge's s2 and s1 are not on the line"
    );
    assert_eq!(line[0].metadata, b"meta-n", "a revision carries its metadata");
    assert_eq!(line[0].state, n.state.to_vec(), "and the state that checked out");
    assert_eq!(
        (spent.revisions, spent.calls),
        (MAX_WALK - 3, MAX_CALLS - 1),
        "one page held the line"
    );
}

#[tokio::test]
async fn the_first_parent_line_ends_before_stop_at_and_at_max() {
    let c = chain(5);
    let (_fake, lore) = history_client(c.clone()).await;
    let mut spent = budget(MAX_WALK, MAX_CALLS);
    let answer = line_of(&lore, &c[4], sig(&c[1]), MAX_WALK, &mut spent).await;
    assert_eq!(
        answer,
        (vec![sig(&c[4]), sig(&c[3]), sig(&c[2])], false),
        "stop_at itself is not on the line"
    );
    assert_eq!(
        line_of(&lore, &c[4], sig(&c[4]), MAX_WALK, &mut spent).await,
        (vec![], false),
        "no push, no line"
    );
    assert_eq!(
        line_of(&lore, &c[4], ZERO, MAX_WALK, &mut spent).await.0.len(),
        5,
        "no stop_at reads to the first"
    );

    let answer = line_of(&lore, &c[4], ZERO, 2, &mut spent).await;
    assert_eq!(
        answer,
        (vec![sig(&c[4]), sig(&c[3])], true),
        "max stops a line that goes on"
    );
    let answer = line_of(&lore, &c[4], sig(&c[1]), 3, &mut spent).await;
    assert!(!answer.1, "max reached right at stop_at is the whole line");
    let answer = line_of(&lore, &c[4], ZERO, 5, &mut spent).await;
    assert!(!answer.1, "max reached at the first revision is the whole line");
}

#[tokio::test]
async fn a_stop_at_off_the_first_parent_line_truncates_it() {
    // A rewind: the old head s1 is only a merged parent, so the line never meets it.
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let m = revision_item(2, [sig(&t0), sig(&s1)]);
    let (_fake, lore) = history_client(vec![t0.clone(), s1.clone(), m.clone()]).await;
    let mut spent = budget(MAX_WALK, MAX_CALLS);
    let answer = line_of(&lore, &m, sig(&s1), MAX_WALK, &mut spent).await;
    assert_eq!(
        answer,
        (vec![sig(&m), sig(&t0)], true),
        "the first revision without stop_at is not the whole line"
    );
}

#[tokio::test]
async fn a_spent_budget_truncates_the_first_parent_line() {
    let c = chain(4);
    let (_fake, lore) = history_client(c.clone()).await;
    let mut shared = budget(3, MAX_CALLS);
    let answer = line_of(&lore, &c[3], ZERO, MAX_WALK, &mut shared).await;
    assert_eq!(
        answer,
        (vec![sig(&c[3]), sig(&c[2]), sig(&c[1])], true),
        "the budget's revisions stop it"
    );
    assert_eq!(shared.revisions, 0);
    // A second walk on the same budget reads nothing.
    assert_eq!(line_of(&lore, &c[1], ZERO, MAX_WALK, &mut shared).await, (vec![], true));

    let mut no_calls = budget(MAX_WALK, 0);
    assert_eq!(
        line_of(&lore, &c[3], ZERO, MAX_WALK, &mut no_calls).await,
        (vec![], true),
        "no call left"
    );
    // A passed deadline is truncated, not an error: a push event never fails on its line.
    // Timeout polls the call first, but a gRPC call is never ready on its first poll, so the
    // passed deadline gives it up before any answer.
    let (_fake, lore) = history_client(c.clone()).await;
    let passed = Instant::now() - std::time::Duration::from_secs(1);
    let mut late = Budget {
        revisions: MAX_WALK,
        calls: MAX_CALLS,
        deadline: passed,
    };
    assert_eq!(
        line_of(&lore, &c[3], ZERO, MAX_WALK, &mut late).await,
        (vec![], true),
        "past the deadline"
    );
    assert_eq!(late.calls, MAX_CALLS - 1, "the call given up is spent");
    // A state that does not check out ends the line there, truncated.
    let forged = signed(9, vec![0; 320]);
    let (_fake, lore) = history_client(vec![forged.clone()]).await;
    let mut fresh = budget(MAX_WALK, MAX_CALLS);
    assert_eq!(
        line_of(&lore, &forged, ZERO, MAX_WALK, &mut fresh).await,
        (vec![], true),
        "a bad state"
    );
}
