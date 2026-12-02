use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::{revision_item, signed, wire_branch, FakeLore};
use super::lore_client::grpc_timeout;
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::Bridge;
use crate::client::{LoreClient, Revision};
use crate::reconcile::{Branch, READ_DEADLINE};
use crate::revisions::LoreRevisions;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::RevisionItem;
use lore_wire::lore::revision::v1::revision_list_request::Start;
use loreapi::{BranchHead, MergedHeads, Revisions, MAX_CANDIDATES, NO_HEAD, UNKNOWN_BRANCH};
use opsapi::Status;

const REPO: RepositoryId = [7; 16];
const MAIN: [u8; 16] = [1; 16];
const GONE: [u8; 16] = [3; 16];
const EMPTY: [u8; 16] = [4; 16];
const ODD: [u8; 16] = [5; 16];
const HEAD_A: [u8; 32] = [0xaa; 32];
const ZERO: [u8; 32] = [0; 32];

fn http_config(addr: std::net::SocketAddr) -> crate::bridge::BridgeConfig {
    config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap()
}

/// A fake accepting only `t1`, holding `main` at `HEAD_A`, a deleted branch, a branch with no
/// revision and one whose head is not a signature.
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
        ];
        state.accept = Some("t1".into());
    }
    let addr = fake.serve(None).await;
    (fake, addr)
}

fn revisions_over(addr: Option<std::net::SocketAddr>) -> LoreRevisions {
    let revisions = LoreRevisions::default();
    let bridge = addr.map(|addr| Arc::new(Bridge::new(http_config(addr), Mint::answering(vec![token("t1")]))));
    revisions.wire(bridge).unwrap();
    revisions
}

#[tokio::test]
async fn branch_get_and_revision_list_carry_partition_bearer_and_deadline() {
    let (fake, addr) = serve_fake().await;
    let item = RevisionItem { number: 4, signature: b"sig-4".to_vec().into(), state: b"state-4".to_vec().into(), ..Default::default() };
    fake.state.lock().unwrap().revisions = vec![item];
    let config = http_config(addr);
    let lore = LoreClient::new(&config, Arc::new(TokenCache::new(Mint::answering(vec![token("t1")]), &config))).unwrap();

    let main = lore.branch_get(&REPO, &MAIN).await.unwrap();
    assert_eq!(main, Some(Branch { id: MAIN.to_vec(), name: "main".into(), head: HEAD_A.to_vec() }));
    let page = lore.revision_list(&REPO, b"sig-4").await.unwrap();
    assert_eq!(page, Some(vec![Revision { signature: b"sig-4".to_vec(), state: b"state-4".to_vec() }]));
    assert_eq!(lore.revision_list(&REPO, b"sig-5").await.unwrap(), None, "an unknown revision");

    let starts: Vec<_> = [b"sig-4", b"sig-5"].map(|anchor| Some(Start::Signature(anchor.to_vec().into()))).into();
    assert_eq!(fake.state.lock().unwrap().revision_starts, starts);
    let seen = fake.seen();
    assert_eq!(seen.iter().map(|s| s.method).collect::<Vec<_>>(), ["BranchGet", "RevisionList", "RevisionList"]);
    for call in seen {
        assert_eq!(call.partition.as_deref(), Some(&REPO[..]), "{}", call.method);
        assert_eq!(call.bearer.as_deref(), Some("Bearer t1"), "{}", call.method);
        let timeout = call.timeout.unwrap_or_else(|| panic!("{} carries no grpc-timeout", call.method));
        assert_eq!(grpc_timeout(&timeout), READ_DEADLINE, "{}", call.method);
    }
}

#[tokio::test]
async fn branch_head_answers_a_live_branch_and_not_found_otherwise() {
    let (_fake, addr) = serve_fake().await;
    let revisions = revisions_over(Some(addr));
    let repository = crate::service::to_hex(&REPO);

    let main = revisions.branch_head(repository.clone(), crate::service::to_hex(&MAIN)).await.unwrap();
    assert_eq!(main, BranchHead { name: "main".into(), head: crate::service::to_hex(&HEAD_A) });
    let e = revisions.branch_head(repository.clone(), crate::service::to_hex(&EMPTY)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, NO_HEAD), "an all-zero head is no head");
    let e = revisions.branch_head(repository.clone(), crate::service::to_hex(&ODD)).await.unwrap_err();
    assert_eq!(e.status, Status::Internal, "a head that is not 32 bytes: {e:?}");
    for (branch, what) in [([9u8; 16], "an unknown branch"), (GONE, "a deleted branch")] {
        let e = revisions.branch_head(repository.clone(), crate::service::to_hex(&branch)).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, UNKNOWN_BRANCH), "{what}");
    }
    let e = revisions.branch_head("7".repeat(31), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let e = revisions.branch_head(repository, "MAIN".into()).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
}

#[tokio::test]
async fn a_refused_token_is_unavailable() {
    let (_fake, addr) = serve_fake().await;
    let revisions = LoreRevisions::default();
    let bridge = Bridge::new(http_config(addr), Mint::answering(vec![token("t2"), token("t3")]));
    revisions.wire(Some(Arc::new(bridge))).unwrap();
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
}

#[tokio::test]
async fn without_a_loreserver_both_answer_unavailable() {
    let revisions = revisions_over(None);
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::client::NO_LORESERVER));
    let repository = crate::service::to_hex(&REPO);
    let e = revisions.merged_heads(repository, "ab".repeat(32), "cd".repeat(32), vec![]).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::client::NO_LORESERVER));
}

#[tokio::test]
async fn register_provides_revisions_under_its_key() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let revisions = ctx.registry().require::<dyn Revisions>(loreapi::revisions_rpc::REGISTRY_KEY);
    let e = revisions.branch_head(crate::service::to_hex(&REPO), crate::service::to_hex(&MAIN)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, crate::client::NO_LORESERVER), "no bridge configured");
    let mut server = edge::Server::new();
    for reg in ctx.contributions(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    let methods = server.methods();
    for method in ["lore.branchHead", "lore.mergedHeads"] {
        assert!(methods.iter().any(|m| m == method), "init serves {method} on the internal edge: {methods:?}");
    }
}

fn hex(item: &RevisionItem) -> String {
    crate::service::to_hex(&item.signature)
}

fn sig(item: &RevisionItem) -> [u8; 32] {
    item.signature.as_ref().try_into().unwrap()
}

/// `Revisions` over a fake whose `RevisionList` knows `known` and puts `newer` on every page.
async fn history(known: Vec<RevisionItem>, newer: Vec<RevisionItem>) -> (FakeLore, LoreRevisions) {
    let (fake, addr) = serve_fake().await;
    {
        let mut state = fake.state.lock().unwrap();
        state.revisions = known;
        state.newer = newer;
    }
    (fake, revisions_over(Some(addr)))
}

async fn merged_heads(
    revisions: &LoreRevisions,
    head: &RevisionItem,
    stop_at: String,
    candidates: &[&RevisionItem],
) -> Result<MergedHeads, opsapi::Error> {
    let candidates = candidates.iter().map(|item| hex(item)).collect();
    revisions.merged_heads(crate::service::to_hex(&REPO), hex(head), stop_at, candidates).await
}

fn found(merged: &[&RevisionItem], truncated: bool) -> MergedHeads {
    MergedHeads { merged: merged.iter().map(|item| hex(item)).collect(), truncated }
}

#[tokio::test]
async fn a_client_merge_reaches_the_source_head_as_parent_one() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let m = revision_item(2, [sig(&t0), sig(&s1)]);
    let other = revision_item(3, [sig(&t0), ZERO]);
    let (_fake, revisions) = history(vec![t0.clone(), s1.clone(), m.clone(), other.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &m, hex(&t0), &[&s1, &other]).await.unwrap();
    assert_eq!(answer, found(&[&s1], false));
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
    assert_eq!(answer, found(&[&s1], false));
}

#[tokio::test]
async fn reversed_parents_end_the_walk_at_stop_at_as_a_parent() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s0 = revision_item(1, [sig(&t0), ZERO]);
    let s1 = revision_item(2, [sig(&s0), ZERO]);
    // A merge with reversed parents: the source in `parent[0]`, the old target head in `parent[1]`.
    let m = revision_item(3, [sig(&s1), sig(&t0)]);
    let (_fake, revisions) = history(vec![t0.clone(), s0.clone(), s1.clone(), m.clone()], vec![]).await;
    // `s0` is a parent of `s1`, so a walk that went on past `m` would reach it.
    let answer = merged_heads(&revisions, &m, hex(&t0), &[&s1, &s0]).await.unwrap();
    assert_eq!(answer, found(&[&s1], false));
}

#[tokio::test]
async fn a_plain_push_of_the_source_revision_is_reached_as_the_head() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let s1 = revision_item(1, [sig(&t0), ZERO]);
    let (_fake, revisions) = history(vec![t0.clone(), s1.clone()], vec![]).await;
    let answer = merged_heads(&revisions, &s1, hex(&t0), &[&s1]).await.unwrap();
    assert_eq!(answer, found(&[&s1], false));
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
    let answer = merged_heads(&revisions, &history_of[3], "0".repeat(64), &[&elsewhere]).await.unwrap();
    assert_eq!(answer, found(&[], false));
    assert_eq!(fake.state.lock().unwrap().revision_starts.len(), 1, "one page holds the whole chain");
}

#[tokio::test]
async fn the_walk_stops_at_stop_at() {
    let c = chain(4);
    let (_fake, revisions) = history(c.clone(), vec![]).await;
    let answer = merged_heads(&revisions, &c[3], hex(&c[2]), &[&c[1], &c[0], &c[2]]).await.unwrap();
    assert_eq!(answer, found(&[&c[2]], false), "nothing below stop_at is tested");
    let answer = merged_heads(&revisions, &c[3], "0".repeat(64), &[&c[0]]).await.unwrap();
    assert_eq!(answer, found(&[&c[0]], false), "an all-zero stop_at walks to the first revision");
}

#[tokio::test]
async fn the_walk_answers_truncated_after_max_walk_revisions() {
    let walk = crate::ancestry::MAX_WALK as u64;
    let long = chain(walk + 2);
    let (fake, revisions) = history(long.clone(), vec![]).await;
    let head = long.last().unwrap();
    let answer = merged_heads(&revisions, head, "0".repeat(64), &[&long[0], &long[1]]).await.unwrap();
    assert_eq!(answer, found(&[&long[1]], true), "the {walk}th revision's parent is tested, the first is past it");
    assert!(fake.state.lock().unwrap().revision_starts.len() > 1, "the walk reads page after page");

    let exact = chain(walk);
    let (_fake, revisions) = history(exact.clone(), vec![]).await;
    let answer = merged_heads(&revisions, exact.last().unwrap(), "0".repeat(64), &[&exact[0]]).await.unwrap();
    assert_eq!(answer, found(&[&exact[0]], false), "a history of exactly {walk} revisions is whole");
}

#[tokio::test]
async fn more_than_max_candidates_or_a_malformed_revision_is_invalid() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let (fake, revisions) = history(vec![t0.clone()], vec![]).await;
    let many = vec![&t0; MAX_CANDIDATES + 1];
    let e = merged_heads(&revisions, &t0, hex(&t0), &many).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "{e:?}");
    let answer = merged_heads(&revisions, &t0, hex(&t0), &vec![&t0; MAX_CANDIDATES]).await.unwrap();
    assert_eq!(answer.merged.len(), MAX_CANDIDATES);
    let repository = crate::service::to_hex(&REPO);
    let malformed = [
        ("AB".repeat(32), hex(&t0), hex(&t0)),
        (hex(&t0), "ab".into(), hex(&t0)),
        (hex(&t0), hex(&t0), "x".into()),
    ];
    for (head, stop_at, candidate) in malformed {
        let e = revisions.merged_heads(repository.clone(), head, stop_at, vec![candidate]).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{e:?}");
    }
    assert_eq!(fake.state.lock().unwrap().revision_starts.len(), 1, "only the valid call reads a page");
}

#[tokio::test]
async fn a_state_that_does_not_check_out_is_internal() {
    let t0 = revision_item(0, [ZERO, ZERO]);
    let good = revision_item(1, [sig(&t0), ZERO]).state.to_vec();
    let short = signed(2, good[..crate::ancestry::STATE_SIZE - 1].to_vec());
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
    let bad = [(&short, "length"), (&magic, "magic"), (&format, "format"), (&forged, "hash"), (&unknown, "unknown")];
    for (head, what) in bad {
        let e = merged_heads(&revisions, head, hex(&t0), &[&t0]).await.unwrap_err();
        assert_eq!(e.status, Status::Internal, "{what}: {e:?}");
        assert!(e.msg.contains(&hex(head)), "{what} names the revision: {e:?}");
    }
    // A bad state behind a merge hop fails the walk too, never answering without the candidate.
    let hopped = revision_item(7, [sig(&t0), sig(&forged)]);
    let (_fake, revisions) = history(vec![t0.clone(), forged.clone(), hopped.clone()], vec![]).await;
    let e = merged_heads(&revisions, &hopped, hex(&t0), &[&t0]).await.unwrap_err();
    assert!(e.status == Status::Internal && e.msg.contains(&hex(&forged)), "{e:?}");
}
