use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use opsapi::{Error, Identity, Status};
use storeapi::{
    ApprovalState, CompanyApproval, CHECKOUT_KEY_USED, CHECKOUT_TOTAL_CHANGED, COMPANY_APPROVAL_CHANGED,
    COMPANY_APPROVAL_NOT_NEEDED, COMPANY_NOT_ALLOWED,
};
use storeevents::{CompanyApprovalChanged, CompanyApprovalState};

use super::tests::setup;
use super::ApprovalRequest;
use crate::checkout_code_tests::{conflict, over_edge, pid, wait_blocked_by};
use crate::company_checkout::tests::anna;
use crate::company_prices::tests::{dead, told, Companies, BUYER, COMPANY, OTHER};
use crate::delivery::tests::CURRENCY;
use crate::order_tests::line;
use crate::tests::unique;
use crate::vat::tests::Kit;
use crate::Service;

/// A request as somebody saw it.
type Saw<'a> = (&'a str, ApprovalState, i64);

async fn revise(svc: &Service, saw: Saw<'_>, r: &ApprovalRequest) -> Result<CompanyApproval, Error> {
    svc.revise_company_approval(anna(), COMPANY.into(), saw.0.into(), Some(saw.1), saw.2, r.clone())
        .await
}

async fn withdraw(svc: &Service, saw: Saw<'_>) -> Result<CompanyApproval, Error> {
    svc.withdraw_company_approval(anna(), COMPANY.into(), saw.0.into(), Some(saw.1), saw.2)
        .await
}

pub(crate) fn again(r: &ApprovalRequest) -> ApprovalRequest {
    ApprovalRequest {
        key: unique("a-"),
        ..r.clone()
    }
}

impl Kit {
    /// The events about requests in the log, oldest first.
    pub(crate) async fn waits_told(&self) -> Vec<CompanyApprovalChanged> {
        let payloads: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'store.company_approval_changed' \
                AND contract_version = 1 ORDER BY producer_xid, tie_breaker",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        payloads
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect()
    }
}

fn waits(id: &str, revision: i64) -> CompanyApprovalChanged {
    CompanyApprovalChanged {
        approval_id: id.into(),
        company_id: COMPANY.into(),
        user_id: BUYER.into(),
        revision,
        state: CompanyApprovalState::Waiting,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_revision_waits_again_at_the_prices_of_now_and_each_is_told_once() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let first = k.over(&[line(&pan, 1)]).await;
    let sent = k.ask(&first).await.unwrap();
    k.ask(&first).await.unwrap();
    let id = sent.id.as_str();
    assert_eq!(k.waits_told().await, [waits(id, 1)], "the repeated key tells nothing");

    k.put(id, "changes_wanted", 60.0).await;
    sqlx::query(
        "UPDATE store.company_approval_revisions SET verdict = 'changes_wanted', decided_by = 'maria', \
                decided_at = now(), comment = 'Fewer'",
    )
    .execute(&k.pool)
    .await
    .unwrap();
    k.product("pan", 2_460, Some(2_300)).await;
    let mut next = k.over(&[line(&pan, 2)]).await;
    next.note = Some(" As agreed ".into());
    let saw = (id, ApprovalState::ChangesWanted, 1);

    let stale = ApprovalRequest {
        shown_total: next.shown_total - 1,
        ..again(&next)
    };
    assert_eq!(told(revise(svc, saw, &stale).await), conflict(CHECKOUT_TOTAL_CHANGED));
    companies.limit(None);
    assert_eq!(
        told(revise(svc, saw, &next).await),
        conflict(COMPANY_APPROVAL_NOT_NEEDED)
    );
    companies.limit(Some((2, CURRENCY)));
    assert_eq!(
        k.one(COMPANY, id).await.unwrap().revision,
        1,
        "a refused one changes nothing"
    );

    let (front, _, running) = over_edge(svc).await;
    let send = |seen_revision| {
        let r = next.clone();
        front.revise_company_approval(
            anna(),
            COMPANY.into(),
            id.into(),
            Some(ApprovalState::ChangesWanted),
            seen_revision,
            r.lines,
            r.key,
            r.delivery_method,
            r.shown_total,
            None,
            r.note,
        )
    };
    let got = send(1).await.unwrap();
    assert_eq!(
        (got.id.as_str(), got.state, got.revision),
        (id, ApprovalState::Waiting, 2)
    );
    assert_eq!((got.total, got.limit.amount), (next.shown_total, 2));
    assert_eq!((got.lines[0].quantity, got.lines[0].unit_price), (2, 2_460));
    assert_eq!(got.note.as_deref(), Some("As agreed"));
    assert_eq!((&got.decision, &got.created_at), (&None, &sent.created_at));
    let days: f64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM $1::text::timestamptz - $2::text::timestamptz) / 86400)::float8",
    )
    .bind(&got.expires_at)
    .bind(&got.asked_at)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert_eq!(days, 14.0);
    let both = [waits(id, 1), waits(id, 2)];
    assert_eq!(k.waits_told().await, both);

    // The key answers its revision as it stands now, and nothing else.
    k.put(id, "rejected", 60.0).await;
    assert_eq!(send(1).await.unwrap().state, ApprovalState::Rejected);
    assert_eq!(
        told(send(2).await),
        conflict(CHECKOUT_KEY_USED),
        "after another revision"
    );
    running.close();
    assert_eq!(
        told(k.ask(&next).await),
        conflict(CHECKOUT_KEY_USED),
        "as a new request"
    );
    assert_eq!(
        told(revise(svc, saw, &first).await),
        conflict(CHECKOUT_KEY_USED),
        "the first key"
    );
    let other = k.ask(&again(&next)).await.unwrap().id;
    let of_other = (other.as_str(), ApprovalState::ChangesWanted, 1);
    assert_eq!(told(revise(svc, of_other, &next).await), conflict(CHECKOUT_KEY_USED));
    assert_eq!(k.waits_told().await, [&both[..], &[waits(&other, 1)]].concat());
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_counts_only_from_the_state_and_the_revision_the_buyer_saw() {
    use ApprovalState::{Approved, ChangesWanted, Expired, Ordered, Rejected, Waiting, Withdrawn};
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let id = &k.ask(&good).await.unwrap().id;
    let mut revision = 1;
    let changed = |state: &str, revision: i64| {
        let msg = format!("{COMPANY_APPROVAL_CHANGED}: the request is {state} at revision {revision}");
        (Status::Conflict, msg)
    };
    let refused = |r: Result<CompanyApproval, Error>| r.map_err(|e| (e.status, e.msg)).unwrap_err();
    let stands = [
        ("waiting", 60.0, Waiting, "waiting"),
        ("changes_wanted", 60.0, ChangesWanted, "changes_wanted"),
        ("approved", 60.0, Approved, "approved"),
        ("rejected", 60.0, Rejected, "rejected"),
        ("waiting", -1.0, Expired, "expired"),
        ("changes_wanted", -1.0, Expired, "expired"),
        ("approved", -1.0, Expired, "expired"),
        ("approved", 60.0, Ordered, "ordered"),
    ];
    for (state, seconds, now, word) in stands {
        if now == Ordered {
            k.tie(id, &pan).await;
        }
        for seen in [Waiting, ChangesWanted] {
            k.put(id, state, seconds).await;
            let older = (id.as_str(), seen, revision + 1);
            assert_eq!(
                refused(revise(svc, older, &again(&good)).await),
                changed(word, revision)
            );
            let answer = revise(svc, (id, seen, revision), &again(&good)).await;
            if seen == now {
                revision += 1;
                let got = answer.unwrap();
                assert_eq!((got.state, got.revision), (Waiting, revision), "{word}");
            } else {
                assert_eq!(refused(answer), changed(word, revision), "{seen:?}");
            }
        }
        for seen in [Waiting, ChangesWanted, Approved] {
            k.put(id, state, seconds).await;
            let older = (id.as_str(), seen, revision + 1);
            assert_eq!(refused(withdraw(svc, older).await), changed(word, revision));
            let answer = withdraw(svc, (id, seen, revision)).await;
            if seen == now {
                let got = answer.unwrap();
                assert_eq!((got.state, got.revision, got.expires_at), (Withdrawn, revision, None));
                assert_eq!(
                    withdraw(svc, (id, seen, revision)).await.unwrap().state,
                    Withdrawn,
                    "again"
                );
                let late = revise(svc, (id, Waiting, revision), &again(&good)).await;
                assert_eq!(refused(late), changed("withdrawn", revision));
            } else {
                assert_eq!(refused(answer), changed(word, revision), "{seen:?}");
            }
        }
    }
    assert_eq!(revision, 3);
    let told: Vec<_> = (1..=revision).map(|r| waits(id, r)).collect();
    assert_eq!(k.waits_told().await, told, "a withdrawal is not told");
    k.close().await;
}

/// Waits until this many sessions of the database are held up by another.
pub(crate) async fn wait_queued(k: &Kit, sessions: i64) {
    for _ in 0..500 {
        let queued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0",
        )
        .fetch_one(&k.pool)
        .await
        .unwrap();
        if queued >= sessions {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the two do not wait for the request");
}

#[tokio::test(flavor = "multi_thread")]
async fn of_a_new_revision_and_a_withdrawal_at_once_the_first_counts() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    for revision_first in [true, false] {
        let before = k.waits_told().await.len();
        let id = k.ask(&again(&good)).await.unwrap().id;
        let mut tx = k.pool.begin().await.unwrap();
        let holder = pid(&mut tx).await;
        sqlx::query("SELECT 1 FROM store.company_approvals WHERE id = $1 FOR UPDATE")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .unwrap();
        let start = |revises: bool| {
            let (svc, id, r) = (k.s.svc().clone(), id.clone(), again(&good));
            tokio::spawn(async move {
                let saw = (id.as_str(), ApprovalState::Waiting, 1);
                if revises {
                    revise(&svc, saw, &r).await
                } else {
                    withdraw(&svc, saw).await
                }
            })
        };
        let first = start(revision_first);
        wait_blocked_by(&k.pool, holder).await;
        let second = start(!revision_first);
        wait_queued(&k, 2).await;
        tx.commit().await.unwrap();
        let (first, second) = (first.await.unwrap().unwrap(), second.await.unwrap());
        assert_eq!(told(second), conflict(COMPANY_APPROVAL_CHANGED), "{revision_first}");
        let want = match revision_first {
            true => (ApprovalState::Waiting, 2),
            false => (ApprovalState::Withdrawn, 1),
        };
        assert_eq!((first.state, first.revision), want);
        assert_eq!(k.one(COMPANY, &id).await.unwrap(), first);
        assert_eq!(k.waits_told().await.len() - before, want.1 as usize);
    }

    // Two pages with a revision each, and one page that sends twice.
    let svc = k.s.svc();
    let id = k.ask(&again(&good)).await.unwrap().id;
    let before = k.waits_told().await.len();
    let (one, two) = (again(&good), again(&good));
    let saw = (id.as_str(), ApprovalState::Waiting, 1);
    let (a, b) = tokio::join!(revise(svc, saw, &one), revise(svc, saw, &two));
    let (made, refused) = if a.is_ok() { (a, b) } else { (b, a) };
    assert_eq!(made.unwrap().revision, 2);
    assert_eq!(told(refused), conflict(COMPANY_APPROVAL_CHANGED));
    let (saw, twice) = ((id.as_str(), ApprovalState::Waiting, 2), again(&good));
    let (a, b) = tokio::join!(revise(svc, saw, &twice), revise(svc, saw, &twice));
    assert_eq!((a.unwrap().revision, b.unwrap().revision), (3, 3));
    assert_eq!(k.waits_told().await.len() - before, 2);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_its_buyer_changes_a_request_and_only_while_they_buy_for_the_company() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let (theirs, elsewhere) = (
        k.ask(&again(&good)).await.unwrap().id,
        k.ask(&again(&good)).await.unwrap().id,
    );
    sqlx::query(
        "UPDATE store.company_approvals SET user_id = CASE WHEN id = $1 THEN 'bob' ELSE user_id END, \
                company_id = CASE WHEN id = $2 THEN $3 ELSE company_id END",
    )
    .bind(&theirs)
    .bind(&elsewhere)
    .bind(OTHER)
    .execute(&k.pool)
    .await
    .unwrap();
    let unknown = (Status::NotFound, "no such request".to_owned());
    let told_whole = |r: Result<CompanyApproval, Error>| r.map_err(|e| (e.status, e.msg)).unwrap_err();
    for id in [&theirs, &elsewhere, OTHER, "x", "a\0b"] {
        let saw = (id, ApprovalState::Waiting, 1);
        assert_eq!(told_whole(revise(svc, saw, &again(&good)).await), unknown, "{id:?}");
        assert_eq!(told_whole(withdraw(svc, saw).await), unknown, "{id:?}");
    }
    let untouched: i64 =
        sqlx::query_scalar("SELECT count(*) FROM store.company_approvals WHERE state = 'waiting' AND revision = 1")
            .fetch_one(&k.pool)
            .await
            .unwrap();
    assert_eq!(untouched, 2);

    let id = k.ask(&again(&good)).await.unwrap().id;
    companies.removed.store(true, Ordering::SeqCst);
    let not_allowed = (Status::Forbidden, COMPANY_NOT_ALLOWED.to_owned());
    let saw = (id.as_str(), ApprovalState::Waiting, 1);
    assert_eq!(told(revise(svc, saw, &again(&good)).await), not_allowed);
    assert_eq!(told(withdraw(svc, saw).await), not_allowed);
    k.close().await;
}

/// Nothing answers behind the service, so `Invalid` came before the company was asked for.
#[tokio::test]
async fn a_change_that_says_not_what_was_seen_is_invalid() {
    use ApprovalState::{Approved, Expired, Ordered, Rejected, Waiting, Withdrawn};
    let svc = Arc::new(dead(None));
    let ask = |seen: Option<ApprovalState>, revision: i64, revises: bool| {
        let svc = svc.clone();
        async move {
            let (who, company, id) = (Identity::user(BUYER), COMPANY.to_owned(), OTHER.to_owned());
            let answer = if revises {
                let r = ApprovalRequest {
                    lines: vec![line(OTHER, 1)],
                    key: "k".into(),
                    delivery_method: None,
                    shown_total: 1,
                    code: None,
                    note: None,
                };
                svc.revise_company_approval(who, company, id, seen, revision, r).await
            } else {
                svc.withdraw_company_approval(who, company, id, seen, revision).await
            };
            answer.unwrap_err().status
        }
    };
    for revises in [true, false] {
        for seen in [None, Some(Ordered), Some(Rejected), Some(Withdrawn), Some(Expired)] {
            assert_eq!(ask(seen, 1, revises).await, Status::Invalid, "{seen:?} {revises}");
        }
        assert_eq!(ask(Some(Waiting), 0, revises).await, Status::Invalid);
        assert_eq!(ask(Some(Waiting), 1, revises).await, Status::Unavailable);
    }
    assert_eq!(ask(Some(Approved), 1, true).await, Status::Invalid);
    let known = dead(Some(Companies::default()));
    let nul = known.withdraw_company_approval(anna(), COMPANY.into(), "a\0b".into(), Some(Waiting), 1);
    assert_eq!(nul.await.unwrap_err().status, Status::NotFound, "before any statement");
}
