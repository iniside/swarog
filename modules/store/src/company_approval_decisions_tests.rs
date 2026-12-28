use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use companiesapi::CompanyRole;
use opsapi::{Error, Identity, Status};
use storeapi::{
    ApprovalState, ApprovalVerdict, CompanyApproval, CompanyApprovalPage, COMPANY_APPROVALS_NOT_ALLOWED,
    COMPANY_APPROVAL_CHANGED, COMPANY_APPROVAL_OWN, COMPANY_NO_ANSWER, MAX_APPROVAL_TEXT_BYTES,
};
use storeevents::{CompanyApprovalChanged, CompanyApprovalState};

use crate::checkout_code_tests::{conflict, over_edge, pid, wait_blocked_by};
use crate::company_approvals::changes_tests::{again, wait_queued};
use crate::company_approvals::tests::setup;
use crate::company_checkout::tests::anna;
use crate::company_prices::tests::{dead, told, Companies, BUYER, COMPANY, OTHER};
use crate::delivery::tests::CURRENCY;
use crate::order_tests::line;
use crate::Service;

pub(crate) const MANAGER: &str = "maria";
const SECOND: &str = "mark";
const ACCOUNTANT: &str = "adam";

pub(crate) fn give_roles(companies: &Companies) {
    *companies.roles.lock().unwrap() = HashMap::from([
        (MANAGER, CompanyRole::Manager),
        (SECOND, CompanyRole::Manager),
        (ACCOUNTANT, CompanyRole::Accountant),
        ("bob", CompanyRole::Buyer),
    ]);
}

pub(crate) async fn decide(
    svc: &Service,
    who: &str,
    id: &str,
    revision: i64,
    verdict: ApprovalVerdict,
    comment: Option<&str>,
) -> Result<CompanyApproval, Error> {
    let comment = comment.map(Into::into);
    svc.decide_company_approval(
        Identity::user(who),
        COMPANY.into(),
        id.into(),
        revision,
        Some(verdict),
        comment,
    )
    .await
}

async fn page(
    svc: &Service,
    who: &str,
    state: Option<ApprovalState>,
    cursor: &str,
    limit: i64,
) -> Result<CompanyApprovalPage, Error> {
    svc.company_approvals(Identity::user(who), COMPANY.into(), state, cursor.into(), limit)
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_is_told_once_and_the_buyer_does_not_read_who_gave_it() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let (front, _, running) = over_edge(svc).await;
    let cases = [
        (
            ApprovalVerdict::Approved,
            None,
            ApprovalState::Approved,
            CompanyApprovalState::Approved,
            Some(7.0),
        ),
        (
            ApprovalVerdict::Rejected,
            Some(" Too much\n"),
            ApprovalState::Rejected,
            CompanyApprovalState::Rejected,
            None,
        ),
        (
            ApprovalVerdict::ChangesWanted,
            Some("Fewer"),
            ApprovalState::ChangesWanted,
            CompanyApprovalState::ChangesWanted,
            Some(14.0),
        ),
    ];
    for (verdict, comment, state, event, days) in cases {
        let id = k.ask(&again(&good)).await.unwrap().id;
        // An hour before it runs out, so the time of the verdict counts.
        k.put(&id, "waiting", 3_600.0).await;
        let before = k.waits_told().await.len();
        let send = |company: String| {
            let who = Identity::user(MANAGER);
            front.decide_company_approval(who, company, id.clone(), 1, Some(verdict), comment.map(Into::into))
        };
        let got = send(COMPANY.to_uppercase()).await.unwrap();
        let decision = got.decision.clone().unwrap();
        assert_eq!((got.state, got.revision, decision.verdict), (state, 1, verdict));
        assert_eq!(decision.decided_by.as_deref(), Some(MANAGER));
        assert_eq!(decision.comment.as_deref(), comment.map(str::trim));
        let good_for: Option<f64> = sqlx::query_scalar(
            "SELECT (extract(epoch FROM $1::text::timestamptz - $2::text::timestamptz) / 86400)::float8",
        )
        .bind(&got.expires_at)
        .bind(&decision.decided_at)
        .fetch_one(&k.pool)
        .await
        .unwrap();
        assert_eq!(good_for, days);

        assert_eq!(send(COMPANY.into()).await.unwrap(), got, "a repeat");
        let told_since = k.waits_told().await.split_off(before);
        let want = CompanyApprovalChanged {
            approval_id: id.clone(),
            company_id: COMPANY.into(),
            user_id: BUYER.into(),
            revision: 1,
            state: event,
        };
        assert_eq!(told_since, [want]);

        let other = decide(svc, MANAGER, &id, 1, verdict, Some("Something else")).await;
        assert_eq!(told(other), conflict(COMPANY_APPROVAL_CHANGED));
        let second = decide(svc, SECOND, &id, 1, verdict, comment).await;
        assert_eq!(told(second), conflict(COMPANY_APPROVAL_CHANGED));

        let mine = k.one(COMPANY, &id).await.unwrap().decision.unwrap();
        assert_eq!((mine.decided_by, mine.comment), (None, decision.comment));
        assert_eq!(
            k.mine("", 1).await.unwrap().items[0]
                .decision
                .as_ref()
                .unwrap()
                .decided_by,
            None
        );
        let one = front.company_approval(Identity::user(ACCOUNTANT), COMPANY.into(), id.clone());
        assert_eq!(one.await.unwrap(), got);

        // A repeat is asked for the role like any other decision.
        companies.roles.lock().unwrap().remove(MANAGER);
        let removed = (Status::Forbidden, COMPANY_APPROVALS_NOT_ALLOWED.to_owned());
        assert_eq!(told(send(COMPANY.into()).await), removed);
        give_roles(&companies);
    }
    running.close();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_counts_only_for_a_request_that_waits_at_the_revision_seen() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let id = k.ask(&good).await.unwrap().id;
    let revised = svc.revise_company_approval(
        anna(),
        COMPANY.into(),
        id.clone(),
        Some(ApprovalState::Waiting),
        1,
        again(&good),
    );
    assert_eq!(revised.await.unwrap().revision, 2);
    let before = k.waits_told().await.len();
    let verdict = ApprovalVerdict::Approved;
    let changed = |state: &str| {
        let msg = format!("{COMPANY_APPROVAL_CHANGED}: the request is {state} at revision 2");
        (Status::Conflict, msg)
    };
    let refused = |r: Result<CompanyApproval, Error>| r.map_err(|e| (e.status, e.msg)).unwrap_err();
    for older in [1, 3] {
        assert_eq!(
            refused(decide(svc, MANAGER, &id, older, verdict, None).await),
            changed("waiting")
        );
    }
    let stands = [
        ("changes_wanted", 60.0, "changes_wanted"),
        ("approved", 60.0, "approved"),
        ("rejected", 60.0, "rejected"),
        ("withdrawn", 60.0, "withdrawn"),
        ("waiting", -1.0, "expired"),
        ("approved", 60.0, "ordered"),
    ];
    for (state, seconds, word) in stands {
        if word == "ordered" {
            k.tie(&id, &pan).await;
        }
        k.put(&id, state, seconds).await;
        assert_eq!(
            refused(decide(svc, MANAGER, &id, 2, verdict, None).await),
            changed(word)
        );
    }

    let elsewhere = k.ask(&again(&good)).await.unwrap().id;
    let own = k.ask(&again(&good)).await.unwrap().id;
    sqlx::query("UPDATE store.company_approvals SET company_id = $2 WHERE id = $1")
        .bind(&elsewhere)
        .bind(OTHER)
        .execute(&k.pool)
        .await
        .unwrap();
    for unknown in [elsewhere.as_str(), OTHER, "x", "a\0b"] {
        let want = (Status::NotFound, "no such request".to_owned());
        assert_eq!(refused(decide(svc, MANAGER, unknown, 1, verdict, None).await), want);
        let read = svc.company_approval(Identity::user(MANAGER), COMPANY.into(), unknown.into());
        assert_eq!(refused(read.await), want);
    }
    // The buyer became a manager since.
    companies.roles.lock().unwrap().insert(BUYER, CompanyRole::Manager);
    let by_buyer = decide(svc, BUYER, &own, 1, verdict, None).await;
    assert_eq!(told(by_buyer), (Status::Forbidden, COMPANY_APPROVAL_OWN.to_owned()));
    assert_eq!(k.one(COMPANY, &own).await.unwrap().state, ApprovalState::Waiting);
    assert_eq!(k.waits_told().await.len(), before + 2, "only the two that were sent");
    k.close().await;
}

/// The database is out of reach, so whoever gets there gets `Internal`: the role is asked for before a connection.
#[tokio::test]
async fn a_manager_decides_an_accountant_reads_and_nobody_else_learns_anything() {
    let companies = Companies::default();
    give_roles(&companies);
    let svc = dead(Some(companies));
    let ask = |who: &'static str, company: &'static str| {
        let svc = &svc;
        async move {
            let who = || Identity::user(who);
            let of = |e: Error| (e.status, e.msg);
            let list = svc
                .company_approvals(who(), company.into(), None, String::new(), 0)
                .await;
            let one = svc.company_approval(who(), company.into(), OTHER.into()).await;
            let count = svc.waiting_company_approvals(who(), company.into()).await;
            let reads = [of(list.unwrap_err()), of(one.unwrap_err()), of(count.unwrap_err())];
            assert!(reads.iter().all(|read| read == &reads[0]), "{reads:?}");
            let verdict = Some(ApprovalVerdict::Approved);
            let decided = svc.decide_company_approval(who(), company.into(), OTHER.into(), 1, verdict, None);
            (reads[0].clone(), of(decided.await.unwrap_err()))
        }
    };
    let (read, decided) = ask(MANAGER, COMPANY).await;
    assert_eq!((read.0, decided.0), (Status::Internal, Status::Internal));
    let stranger = ask("carl", COMPANY).await;
    for refusal in [&stranger.0, &stranger.1] {
        assert_eq!(refusal.0, Status::Forbidden);
        assert!(refusal.1.starts_with(COMPANY_APPROVALS_NOT_ALLOWED), "{}", refusal.1);
    }
    let (read, decided) = ask(ACCOUNTANT, COMPANY).await;
    assert_eq!((read.0, &decided), (Status::Internal, &stranger.1));
    assert_eq!(ask("bob", COMPANY).await, stranger, "a buyer");
    for company in [OTHER, "not-an-id", ""] {
        assert_eq!(ask(MANAGER, company).await, stranger, "{company:?}");
    }
    let (read, decided) = {
        let older = dead(None);
        let read = page(&older, MANAGER, None, "", 0).await;
        (
            told(read),
            told(decide(&older, MANAGER, OTHER, 1, ApprovalVerdict::Approved, None).await),
        )
    };
    assert_eq!(read, (Status::Unavailable, COMPANY_NO_ANSWER.to_owned()));
    assert_eq!(decided, read);

    // Malformed ones are told before anybody is asked.
    let long = "a".repeat(MAX_APPROVAL_TEXT_BYTES + 1);
    let malformed = [
        (0, Some(ApprovalVerdict::Approved), None),
        (1, None, Some("Fine")),
        (1, Some(ApprovalVerdict::Rejected), None),
        (1, Some(ApprovalVerdict::ChangesWanted), Some(" \n")),
        (1, Some(ApprovalVerdict::Approved), Some(long.as_str())),
        (1, Some(ApprovalVerdict::Approved), Some("a\0b")),
    ];
    for (revision, verdict, comment) in malformed {
        let who = Identity::user("carl");
        let comment = comment.map(Into::into);
        let e = svc.decide_company_approval(who, COMPANY.into(), OTHER.into(), revision, verdict, comment);
        assert_eq!(e.await.unwrap_err().status, Status::Invalid, "{revision} {verdict:?}");
    }
    for (cursor, limit) in [("garbage", 0), ("", -1)] {
        let e = page(&svc, "carl", None, cursor, limit).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_of_two_managers_or_of_a_manager_and_the_buyer_counts() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Does {
        Approves,
        Rejects,
        Withdraws,
    }
    use Does::{Approves, Rejects, Withdraws};
    let pairs = [
        (Approves, Rejects),
        (Rejects, Approves),
        (Approves, Withdraws),
        (Withdraws, Approves),
    ];
    for (first, second) in pairs {
        let before = k.waits_told().await.len();
        let id = k.ask(&again(&good)).await.unwrap().id;
        let mut tx = k.pool.begin().await.unwrap();
        let holder = pid(&mut tx).await;
        sqlx::query("SELECT 1 FROM store.company_approvals WHERE id = $1 FOR UPDATE")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .unwrap();
        let start = |does: Does| {
            let (svc, id): (Arc<Service>, _) = (k.s.svc().clone(), id.clone());
            tokio::spawn(async move {
                match does {
                    Approves => decide(&svc, MANAGER, &id, 1, ApprovalVerdict::Approved, None).await,
                    Rejects => decide(&svc, SECOND, &id, 1, ApprovalVerdict::Rejected, Some("No")).await,
                    Withdraws => {
                        let waits = Some(ApprovalState::Waiting);
                        svc.withdraw_company_approval(anna(), COMPANY.into(), id, waits, 1)
                            .await
                    }
                }
            })
        };
        let one = start(first);
        wait_blocked_by(&k.pool, holder).await;
        let two = start(second);
        wait_queued(&k, 2).await;
        tx.commit().await.unwrap();
        let (one, two) = (one.await.unwrap().unwrap(), two.await.unwrap());
        let want = match first {
            Approves => ApprovalState::Approved,
            Rejects => ApprovalState::Rejected,
            Withdraws => ApprovalState::Withdrawn,
        };
        assert_eq!(one.state, want);
        assert_eq!(told(two), conflict(COMPANY_APPROVAL_CHANGED), "{first:?} {second:?}");
        assert_eq!(k.one(COMPANY, &id).await.unwrap().state, want);
        let decided = usize::from(first != Withdraws);
        assert_eq!(k.waits_told().await.len() - before, 1 + decided);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_runs_out_while_a_verdict_waits_for_it_is_not_decided() {
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let id = k.ask(&good).await.unwrap().id;
    k.put(&id, "waiting", 3.0).await;
    let mut tx = k.pool.begin().await.unwrap();
    let holder = pid(&mut tx).await;
    sqlx::query("SELECT 1 FROM store.company_approvals WHERE id = $1 FOR UPDATE")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let late = {
        let (svc, id) = (k.s.svc().clone(), id.clone());
        tokio::spawn(async move { decide(&svc, MANAGER, &id, 1, ApprovalVerdict::Approved, None).await })
    };
    wait_blocked_by(&k.pool, holder).await;
    let began_in_time: bool = sqlx::query_scalar(
        "SELECT a.expires_at > (SELECT max(s.xact_start) FROM pg_stat_activity s \
                                 WHERE $2 = ANY (pg_blocking_pids(s.pid))) \
           FROM store.company_approvals a WHERE a.id = $1",
    )
    .bind(&id)
    .bind(holder)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert!(began_in_time);
    tokio::time::sleep(Duration::from_millis(3_100)).await;
    tx.commit().await.unwrap();
    let e = late.await.unwrap().unwrap_err();
    assert_eq!(
        e.msg,
        format!("{COMPANY_APPROVAL_CHANGED}: the request is expired at revision 1")
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_hold_the_requests_of_the_company_by_how_they_stand() {
    use ApprovalState::{Approved, ChangesWanted, Expired, Ordered, Rejected, Waiting, Withdrawn};
    let Some((k, companies)) = setup().await else { return };
    companies.limit(Some((1, CURRENCY)));
    give_roles(&companies);
    let svc = k.s.svc();
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let good = k.over(&[line(&pan, 1)]).await;
    let stands = [
        ("waiting", 60.0, Waiting),
        ("waiting", 60.0, Waiting),
        ("waiting", -1.0, Expired),
        ("changes_wanted", 60.0, ChangesWanted),
        ("approved", 60.0, Approved),
        ("approved", 60.0, Ordered),
        ("rejected", 60.0, Rejected),
        ("withdrawn", 60.0, Withdrawn),
    ];
    let mut newest_first = Vec::new();
    for (i, (state, seconds, now)) in stands.into_iter().enumerate() {
        let id = k.ask(&again(&good)).await.unwrap().id;
        k.put(&id, state, seconds).await;
        if now == Ordered {
            k.tie(&id, &pan).await;
        }
        if i == 1 {
            // Of another buyer of the company.
            sqlx::query("UPDATE store.company_approvals SET user_id = 'bob' WHERE id = $1")
                .bind(&id)
                .execute(&k.pool)
                .await
                .unwrap();
        }
        newest_first.insert(0, (id, now));
    }
    let elsewhere = k.ask(&again(&good)).await.unwrap().id;
    sqlx::query("UPDATE store.company_approvals SET company_id = $2 WHERE id = $1")
        .bind(&elsewhere)
        .bind(OTHER)
        .execute(&k.pool)
        .await
        .unwrap();

    let (mut seen, mut cursor) = (Vec::new(), String::new());
    loop {
        let got = page(svc, ACCOUNTANT, None, &cursor, 3).await.unwrap();
        seen.extend(got.items.into_iter().map(|a| (a.id, a.state)));
        cursor = got.next_cursor;
        if cursor.is_empty() {
            break;
        }
    }
    assert_eq!(seen, newest_first);
    for state in [Waiting, ChangesWanted, Approved, Ordered, Rejected, Withdrawn, Expired] {
        let got = page(svc, MANAGER, Some(state), "", 0).await.unwrap();
        let got: Vec<_> = got.items.into_iter().map(|a| (a.id, a.state)).collect();
        let want: Vec<_> = newest_first.iter().filter(|(_, now)| *now == state).cloned().collect();
        assert_eq!(got, want, "{state:?}");
    }
    let first = page(svc, MANAGER, Some(Waiting), "", 1).await.unwrap();
    let next = page(svc, MANAGER, Some(Waiting), &first.next_cursor, 1).await.unwrap();
    assert_eq!((next.items.len(), next.next_cursor.as_str()), (1, ""));
    let foreign = page(svc, MANAGER, None, &elsewhere, 0).await.unwrap();
    assert_eq!(
        foreign.items,
        [],
        "the request of another company is no place in the list"
    );

    let (front, _, running) = over_edge(svc).await;
    let count = front.waiting_company_approvals(Identity::user(MANAGER), COMPANY.into());
    assert_eq!(count.await.unwrap().count, 2);
    let filtered = front.company_approvals(Identity::user(MANAGER), COMPANY.into(), Some(Expired), String::new(), 0);
    assert_eq!(filtered.await.unwrap().items.len(), 1);
    running.close();

    // The buyer left: the managers still read what they asked for.
    companies.removed.store(true, Ordering::SeqCst);
    assert_eq!(page(svc, MANAGER, Some(Waiting), "", 0).await.unwrap().items.len(), 2);
    k.close().await;
}
