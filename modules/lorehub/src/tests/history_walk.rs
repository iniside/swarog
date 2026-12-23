//! The walks of `ancestry.rs` themselves: what they answer when their budget is spent, and the first-parent line.

use super::fake_lore::{revision_item, signed, FakeLore};
use super::revisions::{chain, http_config, serve_fake, sig, REPO, ZERO};
use super::token_cache::{token, Mint};
use super::*;
use crate::ancestry::{self, Budget, MAX_CALLS, MAX_WALK};
use crate::client::LoreClient;
use crate::token::TokenCache;
use lore_wire::lore::model::v1::RevisionItem;
use opsapi::Status;
use tokio::time::Instant;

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
pub(super) fn merges(count: u64) -> (Vec<RevisionItem>, Vec<RevisionItem>, Vec<RevisionItem>) {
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
