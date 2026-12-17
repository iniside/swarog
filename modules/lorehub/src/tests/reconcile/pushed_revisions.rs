//! The revisions a reconcile puts on its created and pushed events, read through the fake's
//! first-parent lines: newest first, down to the known head or the fork point, at most 50 per event
//! within one budget per reconcile, none for a seeded reconcile, truncated for a failed message read
//! or a known head the transaction sees moved; and whether the branch is the default one.

use super::*;
use crate::metadata::Meta;
use crate::reconcile::{committed_at, cut, RECONCILE_REVISIONS};
use lorehubevents::{MAX_MESSAGE_BYTES, MAX_PUSHED_REVISIONS};

/// Revision `n` of a test line: never [`NONE`].
fn sig(n: u16) -> Signature {
    let mut signature = [0xee; 32];
    signature[..2].copy_from_slice(&n.to_be_bytes());
    signature
}

fn message(n: u16) -> String {
    format!("revision {n}")
}

/// A branch at revision `n`.
fn at(id: [u8; 16], name: &str, n: u16) -> Branch {
    Branch {
        id: id.to_vec(),
        name: name.into(),
        head: sig(n).to_vec(),
        fork_point: None,
    }
}

impl FakeReads {
    /// Revisions `from + 1 ..= to`, each the first parent of the next, `from` the first one's.
    fn line(&self, from: u16, to: u16) {
        let mut parents = self.parents.lock().unwrap();
        let mut messages = self.messages.lock().unwrap();
        for n in from + 1..=to {
            parents.insert(sig(n), sig(n - 1));
            messages.insert(sig(n).to_vec(), message(n));
        }
    }
}

/// The signatures and messages an event carries, and its truncated flag.
fn carried(event: &(String, serde_json::Value)) -> (Vec<(String, String)>, bool) {
    let revisions = event.1["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["signature"].as_str().unwrap().to_string(),
                r["message"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    (revisions, event.1["revisions_truncated"].as_bool().unwrap())
}

/// The revisions `ns`, as an event carries them.
fn expect(ns: impl IntoIterator<Item = u16>) -> Vec<(String, String)> {
    ns.into_iter().map(|n| (to_hex(&sig(n)), message(n))).collect()
}

/// The events of the repository's last reconcile, each with its branch id.
async fn last(pool: &PgPool, id: &RepositoryId, count: usize) -> Vec<(String, serde_json::Value)> {
    let all = events(pool, id).await;
    all[all.len() - count..].to_vec()
}

#[tokio::test]
async fn a_push_carries_its_revisions_newest_first() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 3);
    reads.set_branches(vec![at(MAIN, "main", 3)]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    let pushed = &last(&pool, &id, 1).await[0];
    assert_eq!(pushed.0, lorehubevents::BRANCH_PUSHED.topic());
    assert_eq!(
        carried(pushed),
        (expect([3, 2, 1]), false),
        "the three revisions above the old head, newest first"
    );
    assert_eq!(pushed.1["on_default_branch"], false, "the fake names no default branch");
}

#[tokio::test]
async fn a_new_branch_stops_at_its_fork_point_and_one_without_walks_its_whole_line() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.line(0, 10);
    reads.set_branches(vec![at(MAIN, "main", 10)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    // dev forked at main's 10 and added 11 and 12; root has its own line 100 to 102 from no fork.
    {
        let mut parents = reads.parents.lock().unwrap();
        let mut messages = reads.messages.lock().unwrap();
        for (n, parent) in [(11, 10), (12, 11), (101, 100), (102, 101)] {
            parents.insert(sig(n), sig(parent));
            messages.insert(sig(n).to_vec(), message(n));
        }
        messages.insert(sig(100).to_vec(), message(100));
    }
    let dev = Branch {
        fork_point: Some(sig(10).to_vec()),
        ..at(DEV, "dev", 12)
    };
    let root = at([3; 16], "root", 102);
    reads.set_branches(vec![at(MAIN, "main", 10), dev, root]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(2)
    );

    let created = last(&pool, &id, 2).await;
    assert!(created
        .iter()
        .all(|(topic, _)| topic == lorehubevents::BRANCH_CREATED.topic()));
    assert_eq!(
        carried(&created[0]),
        (expect([12, 11]), false),
        "dev stops at its fork point"
    );
    assert_eq!(
        carried(&created[1]),
        (expect([102, 101, 100]), false),
        "no fork point: the whole line"
    );
}

#[tokio::test]
async fn sixty_revisions_give_fifty_and_truncated() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 60);
    reads.set_branches(vec![at(MAIN, "main", 60)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let (revisions, truncated) = carried(&last(&pool, &id, 1).await[0]);
    assert_eq!(revisions, expect((11..=60).rev()));
    assert_eq!(revisions.len(), MAX_PUSHED_REVISIONS);
    assert!(truncated, "ten revisions above the old head are not carried");
}

#[tokio::test]
async fn the_branches_of_one_reconcile_share_its_budget() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let ids: Vec<[u8; 16]> = (1..=5).map(|b| [b; 16]).collect();
    let base = |b: usize| (b as u16 + 1) * 1000;
    reads.set_branches(ids.iter().enumerate().map(|(b, id)| at(*id, "b", base(b))).collect());
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    for b in 0..ids.len() {
        reads.line(base(b), base(b) + 50);
    }
    reads.set_branches(
        ids.iter()
            .enumerate()
            .map(|(b, id)| at(*id, "b", base(b) + 50))
            .collect(),
    );
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(5)
    );

    let left: Vec<usize> = reads.walks.lock().unwrap().iter().map(|walk| walk.2).collect();
    assert_eq!(
        left,
        vec![RECONCILE_REVISIONS, 150, 100, 50, 0],
        "each walk starts with what the walks before it left"
    );
    let pushed = last(&pool, &id, 5).await;
    for (b, event) in pushed[..4].iter().enumerate() {
        assert_eq!(carried(event), (expect((base(b) + 1..=base(b) + 50).rev()), false));
    }
    assert_eq!(
        carried(&pushed[4]),
        (Vec::new(), true),
        "the fifth branch finds the budget spent"
    );
}

#[tokio::test]
async fn a_seeded_reconcile_walks_nothing_and_carries_no_revisions() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.line(0, 3);
    reads.set_branches(vec![at(MAIN, "main", 3)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let created = &last(&pool, &id, 1).await[0];
    assert_eq!(created.1["seeded"], true);
    assert_eq!(carried(created), (Vec::new(), false));
    assert!(reads.walks.lock().unwrap().is_empty(), "no walk on a seeded reconcile");
}

#[tokio::test]
async fn a_failed_message_read_still_emits_its_revisions_truncated() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 2);
    reads.fail_messages.store(true, Ordering::SeqCst);
    reads.set_branches(vec![at(MAIN, "main", 2)]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    let unread: Vec<(String, String)> = [2, 1].into_iter().map(|n| (to_hex(&sig(n)), String::new())).collect();
    assert_eq!(carried(&last(&pool, &id, 1).await[0]), (unread, true));
}

#[tokio::test]
async fn a_push_to_the_default_branch_says_so() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    *reads.default_branch.lock().unwrap() = Some(MAIN.to_vec());
    reads.set_branches(vec![at(MAIN, "main", 0), at(DEV, "dev", 100)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 1);
    reads.line(100, 101);
    reads.set_branches(vec![at(MAIN, "main", 1), at(DEV, "dev", 101)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let flags: Vec<(String, bool)> = events(&pool, &id)
        .await
        .iter()
        .map(|(topic, payload)| (topic.clone(), payload["on_default_branch"].as_bool().unwrap()))
        .collect();
    let (created, pushed) = (
        lorehubevents::BRANCH_CREATED.topic().to_string(),
        lorehubevents::BRANCH_PUSHED.topic().to_string(),
    );
    assert_eq!(
        flags,
        vec![
            (created.clone(), true),
            (created, false),
            (pushed.clone(), true),
            (pushed, false)
        ]
    );
}

/// Only a reconcile writes `lorehub.branch_heads`, so the transaction sees the head the walk started
/// from; the fake breaks that to prove the event never carries a walk of another change.
#[tokio::test]
async fn a_known_head_moved_after_the_walk_gives_no_revisions_and_truncated() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 3);
    *reads.tamper.lock().unwrap() = Some((pool.clone(), id, MAIN.to_vec(), sig(1).to_vec()));
    reads.set_branches(vec![at(MAIN, "main", 3)]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    let pushed = &last(&pool, &id, 1).await[0];
    assert_eq!(
        pushed.1["previous_head"],
        to_hex(&sig(1)),
        "the transaction's known head"
    );
    assert_eq!(carried(pushed), (Vec::new(), true));
}

#[test]
fn a_long_message_is_cut_on_a_char_boundary() {
    let long = format!("a{}", "é".repeat(MAX_MESSAGE_BYTES));
    let cut = cut(long.clone());
    assert_eq!(
        cut.len(),
        MAX_MESSAGE_BYTES - 1,
        "the second byte of an é is past the limit"
    );
    assert!(long.starts_with(&cut));
    assert_eq!(crate::reconcile::cut("short".into()), "short");
}

#[tokio::test]
async fn a_push_carries_each_revisions_metadata_and_a_blob_without_a_message_is_not_truncated() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 2);
    {
        let mut metadata = reads.metadata.lock().unwrap();
        let full = Meta {
            message: Some("Fix\n\nTask: TRK-1".into()),
            timestamp: Some(1_765_630_000_123),
            created_by: Some("creator".into()),
            committed_by: Some("committer".into()),
        };
        metadata.insert(sig(2).to_vec(), full);
        metadata.insert(
            sig(1).to_vec(),
            Meta {
                committed_by: Some("committer".into()),
                ..Meta::default()
            },
        );
    }
    reads.set_branches(vec![at(MAIN, "main", 2)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let pushed = &last(&pool, &id, 1).await[0];
    assert_eq!(
        pushed.1["revisions_truncated"], false,
        "a blob read with no message is not a failed read"
    );
    let revisions: Vec<lorehubevents::PushedRevision> = serde_json::from_value(pushed.1["revisions"].clone()).unwrap();
    let want = vec![
        lorehubevents::PushedRevision {
            signature: to_hex(&sig(2)),
            message: "Fix\n\nTask: TRK-1".into(),
            committed_at: Some(1_765_630_000_123_000),
            committed_by: Some("committer".into()),
            created_by: Some("creator".into()),
            metadata_read: true,
        },
        lorehubevents::PushedRevision {
            signature: to_hex(&sig(1)),
            committed_by: Some("committer".into()),
            metadata_read: true,
            ..Default::default()
        },
    ];
    assert_eq!(revisions, want, "milliseconds become microseconds");
}

#[tokio::test]
async fn an_unread_blob_carries_metadata_read_false() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 2);
    reads.messages.lock().unwrap().remove(&sig(1).to_vec());
    reads.set_branches(vec![at(MAIN, "main", 2)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let pushed = &last(&pool, &id, 1).await[0];
    assert_eq!(pushed.1["revisions_truncated"], true);
    let read: Vec<bool> = pushed.1["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["metadata_read"].as_bool().unwrap())
        .collect();
    assert_eq!(read, [true, false]);
}

/// A metadata read that answers nothing, as one past the reconcile's deadline does, leaves a revision
/// with the zero metadata hash read: its metadata is empty, never asked for.
#[tokio::test]
async fn empty_metadata_is_read_when_the_metadata_read_answers_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![at(MAIN, "main", 0)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.line(0, 1);
    reads.empty_metadata.lock().unwrap().insert(sig(1));
    reads.fail_messages.store(true, Ordering::SeqCst);
    reads.set_branches(vec![at(MAIN, "main", 1)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let pushed = &last(&pool, &id, 1).await[0];
    assert_eq!(
        pushed.1["revisions_truncated"], false,
        "empty metadata is no failed read"
    );
    let revisions: Vec<lorehubevents::PushedRevision> = serde_json::from_value(pushed.1["revisions"].clone()).unwrap();
    let want = lorehubevents::PushedRevision {
        signature: to_hex(&sig(1)),
        metadata_read: true,
        ..Default::default()
    };
    assert_eq!(revisions, [want]);
}

#[test]
fn a_timestamp_past_i64_in_microseconds_is_left_out() {
    assert_eq!(committed_at(1_765_630_000_123), Some(1_765_630_000_123_000));
    assert_eq!(committed_at(i64::MAX as u64 / 1000), Some(i64::MAX / 1000 * 1000));
    assert_eq!(
        committed_at(i64::MAX as u64 / 1000 + 1),
        None,
        "past i64 once in microseconds"
    );
    assert_eq!(committed_at(u64::MAX), None, "past i64 already");
}

/// A body of `n` bytes of `unit` (repeated whole), a blank line and `trailers`.
fn with_trailers(unit: &str, n: usize, trailers: &str) -> String {
    format!("{}\n\n{trailers}", unit.repeat(n / unit.len()))
}

#[test]
fn a_long_message_keeps_its_trailer_paragraph() {
    let trailers = "Task: TRK-12\nAgent: core-implementer\nCo-Authored-By: Claude <noreply@anthropic.com>";
    let long = with_trailers("body line\n", 3 * 1024, trailers);
    let kept = cut(long.clone());
    assert!(kept.len() <= MAX_MESSAGE_BYTES, "{}", kept.len());
    assert!(
        kept.ends_with(&format!("\n\n{trailers}")),
        "the last paragraph is whole: {kept:?}"
    );
    assert!(
        long.starts_with(kept.split("\n\n").next().unwrap()),
        "the body keeps its start"
    );
    assert_eq!(kept.len(), MAX_MESSAGE_BYTES, "the body fills the room left");

    let trailing = format!("{long}\n\n  \n\t\n");
    assert_eq!(cut(trailing), kept, "trailing blank lines are trimmed first");
}

#[test]
fn a_long_message_with_no_blank_line_or_a_long_last_paragraph_keeps_its_start() {
    let flat = "x".repeat(3 * 1024);
    assert_eq!(cut(flat.clone()), flat[..MAX_MESSAGE_BYTES]);
    let big_last = with_trailers("body ", 2048, &"t".repeat(MAX_MESSAGE_BYTES / 2 + 1));
    assert_eq!(
        cut(big_last.clone()),
        big_last[..MAX_MESSAGE_BYTES],
        "a last paragraph over half the limit"
    );
    let half = with_trailers("body ", 2048, &"t".repeat(MAX_MESSAGE_BYTES / 2));
    assert!(
        cut(half).ends_with(&"t".repeat(MAX_MESSAGE_BYTES / 2)),
        "exactly half the limit is kept"
    );
}

#[test]
fn a_kept_trailer_cuts_the_body_on_a_char_boundary() {
    let trailers = "Task: TRK-7";
    let long = with_trailers("é", 4 * 1024, trailers);
    let kept = cut(long);
    let room = MAX_MESSAGE_BYTES - trailers.len() - 2;
    let body = kept.strip_suffix(&format!("\n\n{trailers}")).unwrap();
    assert_eq!(body.len(), room - room % 2, "the body ends on a whole é");
    assert!(body.chars().all(|c| c == 'é'));
}
