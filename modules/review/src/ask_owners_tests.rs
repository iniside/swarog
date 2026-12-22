//! `ask_owners`: whom it adds, whom it passes over and why, and what happens beside it.

use reviewapi::{
    OwnerNotAsked, OwnersAsked, NOT_ASKED_FULL, NOT_ASKED_NO_RIGHT, NOT_ASKED_REVIEWER, NOT_ASKED_RIGHT_UNREAD,
};

use super::owner_gate::{approve, view, Scene, LOBBY, MAPS, UMAPS};
use super::owner_reads::{owner_pass, OWNER_PASSES};
use super::path_owners::Listed;
use super::purge::{reader, with_purge_cleanup};
use super::*;
use crate::checks::{OWNERS_NOT_KNOWN, REQUEST_MOVED};
use crate::store::ReviewerVerdict;

/// The longest a test waits for a call that another one holds up.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

async fn ask(f: &Fixture, who: &str, id: &str) -> Result<OwnersAsked, Error> {
    f.svc.ask_owners(Identity::user(who), id.to_string()).await
}

fn answer(asked: &[&str], not_asked: &[(&str, &str)]) -> OwnersAsked {
    OwnersAsked {
        asked: asked.iter().map(|h| h.to_string()).collect(),
        not_asked: not_asked
            .iter()
            .map(|(handle, reason)| OwnerNotAsked {
                handle: handle.to_string(),
                reason: reason.to_string(),
            })
            .collect(),
    }
}

async fn reviewers(f: &Fixture, scene: &Scene, id: &str) -> Vec<(String, String)> {
    let view = view(f, &scene.author, id).await;
    view.reviewers.into_iter().map(|r| (r.handle, r.state)).collect()
}

fn listed(reviewers: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = reviewers.iter().map(|(h, s)| (h.to_string(), s.to_string()));
    owned.collect()
}

#[tokio::test]
async fn the_owners_of_unmet_rules_are_added_once_beside_the_reviewers_there() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        let cid = reader(&f, &repository, "Cid#0003");
        let lost = reader(&f, &repository, "Lost#0004");
        let mute = reader(&f, &repository, "Mute#0005");
        let gone = reader(&f, &repository, "Gone#0006");
        let rex = reader(&f, &repository, "Rex#0007");
        reader(&f, &repository, "Doc#0008");
        let rules: [Listed<'_>; 3] = [
            (MAPS, &["Ann#0001", "Bob#0002"]),
            (
                UMAPS,
                &[
                    "Rex#0007",
                    "Bob#0002",
                    "Lost#0004",
                    "Mute#0005",
                    "Gone#0006",
                    "Cid#0003",
                ],
            ),
            ("Docs/", &["Doc#0008"]),
        ];
        let scene = Scene::new(&f, &repository, &rules).await;
        let mr = scene.read_request(&f, &[LOBBY]).await;
        // Rex is a reviewer who may no longer review, and an owner.
        set_list(&f, &scene.author, &mr.id, &["Rex#0007"]).await.unwrap();
        for who in [&rex, &lost] {
            f.authz.revoke_write(who, &repository);
        }
        f.authz.unreachable_for(&mute);
        f.directory.users.lock().unwrap().remove(&gone);
        // An owner is added under the handle they have now.
        f.directory.insert(&cid, "Cid Renamed#0003");
        approve(&f, &ann, &mr.id).await;
        let before = events_of(&p, "review.updated", &mr.id).await.len();

        let passed_over = [
            ("Rex#0007", NOT_ASKED_REVIEWER),
            ("Lost#0004", NOT_ASKED_NO_RIGHT),
            ("Mute#0005", NOT_ASKED_RIGHT_UNREAD),
            ("Gone#0006", NOT_ASKED_NO_RIGHT),
        ];
        let asked = ask(&f, &scene.author, &mr.id).await.unwrap();
        assert_eq!(asked, answer(&["Bob#0002", "Cid#0003"], &passed_over));
        let now = listed(&[
            ("Rex#0007", REVIEWER_REQUESTED),
            ("Ann#0001", REVIEWER_APPROVED),
            ("Bob#0002", REVIEWER_REQUESTED),
            ("Cid Renamed#0003", REVIEWER_REQUESTED),
        ]);
        assert_eq!(reviewers(&f, &scene, &mr.id).await, now, "nobody is removed");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), before + 1);
        let event = events.last().unwrap();
        assert_eq!(event["change"], "reviewers");
        assert_eq!(strings(&event["added_reviewer_ids"]), [bob.clone(), cid.clone()]);
        assert_eq!(strings(&event["reviewer_ids"]).len(), 4);
        assert_eq!(event["actor_handle"], "Zed#0009");
        let detail: String = sqlx::query_scalar(
            "SELECT detail FROM review.timeline_events WHERE merge_request_id = $1::uuid \
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(&mr.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(detail, "+Bob#0002,+Cid Renamed#0003");

        let again = ask(&f, &scene.author, &mr.id).await.unwrap();
        assert_eq!(again.asked, Vec::<String>::new());
        assert!(again.not_asked.contains(&OwnerNotAsked {
            handle: "Bob#0002".into(),
            reason: NOT_ASKED_REVIEWER.into(),
        }));
        assert_eq!(events_of(&p, "review.updated", &mr.id).await.len(), before + 1);
        approve(&f, &bob, &mr.id).await;
        assert_eq!(ask(&f, &scene.author, &mr.id).await.unwrap(), OwnersAsked::default());
        let sent = serde_json::to_string(&asked).unwrap();
        assert!(!sent.contains("7e000000-"), "{sent}");
    })
    .await;
}

#[tokio::test]
async fn the_last_places_go_to_one_owner_of_each_rule_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        for handle in ["Ann#0001", "Bob#0002", "Cid#0003"] {
            reader(&f, &repository, handle);
        }
        let rules: [Listed<'_>; 2] = [(MAPS, &["Ann#0001", "Bob#0002"]), (UMAPS, &["Cid#0003"])];
        let scene = Scene::new(&f, &repository, &rules).await;
        let mr = scene.read_request(&f, &[LOBBY]).await;
        let present: Vec<String> = (0..MAX_REVIEWERS - 2).map(|n| format!("Many#{n:04}")).collect();
        for handle in &present {
            reader(&f, &repository, handle);
        }
        let present: Vec<&str> = present.iter().map(String::as_str).collect();
        set_list(&f, &scene.author, &mr.id, &present).await.unwrap();

        let full = answer(&["Ann#0001", "Cid#0003"], &[("Bob#0002", NOT_ASKED_FULL)]);
        assert_eq!(ask(&f, &scene.author, &mr.id).await.unwrap(), full);
        assert_eq!(reviewers(&f, &scene, &mr.id).await.len(), MAX_REVIEWERS);
        let again = ask(&f, &scene.author, &mr.id).await.unwrap();
        assert!(again.asked.is_empty(), "{again:?}");
    })
    .await;
}

#[tokio::test]
async fn only_the_author_who_may_write_asks_and_only_when_the_owners_are_known() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let ann = reader(&f, &repository, "Ann#0001");
        let scene = Scene::new(&f, &repository, &[(MAPS, &["Ann#0001"])]).await;
        let mr = scene.request_by(&f, &scene.author, &[LOBBY]).await;
        let early = ask(&f, &scene.author, &mr.id).await;
        assert_err(early, Status::Conflict, OWNERS_NOT_KNOWN, "before the files are read");
        owner_pass(&f, &repository).await;

        for (who, status, why) in [
            (&ann, Status::Forbidden, NOT_AUTHOR),
            (&scene.boss, Status::Forbidden, NOT_AUTHOR),
            (&user(), Status::NotFound, NO_MERGE_REQUEST),
        ] {
            assert_err(ask(&f, who, &mr.id).await, status, why, "not the author");
        }
        let nobody = f.svc.ask_owners(Identity::none(), mr.id.clone()).await;
        assert_err(nobody, Status::Invalid, "missing user identity", "nobody signed in");
        f.authz.revoke_write(&scene.author, &repository);
        let reads_only = ask(&f, &scene.author, &mr.id).await;
        assert_err(reads_only, Status::Forbidden, NOT_WRITER, "an author without write");
        f.authz.grant_write(&scene.author, &repository);
        *f.directory.down.lock().unwrap() = true;
        let down = ask(&f, &scene.author, &mr.id).await.unwrap_err();
        assert_eq!(down.status, Status::Unavailable);
        *f.directory.down.lock().unwrap() = false;
        assert!(reviewers(&f, &scene, &mr.id).await.is_empty(), "nothing was written");

        let (author, head) = (Identity::user(&scene.author), mr.source_head.clone());
        let overridden = f.svc.override_review(author, mr.id.clone(), head, "Urgent".into());
        overridden.await.unwrap();
        assert_eq!(ask(&f, &scene.author, &mr.id).await.unwrap(), OwnersAsked::default());
        assert!(
            reviewers(&f, &scene, &mr.id).await.is_empty(),
            "the override asks nobody"
        );
        f.svc.close(Identity::user(&scene.author), mr.id.clone()).await.unwrap();
        assert_err(
            ask(&f, &scene.author, &mr.id).await,
            Status::Conflict,
            NOT_OPEN,
            "a closed one",
        );
    })
    .await;
}

/// The call has read whom to ask and waits for a lock while the merge request or the list changes.
#[tokio::test]
async fn what_changed_before_the_lock_decides_whom_to_ask() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let ann = reader(&f, &repository, "Ann#0001");
    let bob = reader(&f, &repository, "Bob#0002");
    let late = reader(&f, &repository, "Late#0003");
    let p = pool.clone();
    let users = vec![ann.clone(), bob.clone(), late.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _serial = OWNER_PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let rules: [Listed<'_>; 2] = [(MAPS, &["Ann#0001"]), (UMAPS, &["Bob#0002"])];
        let scene = Scene::new(&f, &repository, &rules).await;
        let mr = scene.read_request(&f, &[LOBBY]).await;
        let asking = || {
            let (f, author, id) = (f.clone(), scene.author.clone(), mr.id.clone());
            tokio::spawn(async move { ask(&f, &author, &id).await })
        };
        let blocker = || async {
            let mut tx = p.begin().await.unwrap();
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            (tx, pid)
        };

        // Another list: its owner's right was never read.
        let (mut tx, pid) = blocker().await;
        f.svc.store.lock_repository_tx(&mut tx, &repository).await.unwrap();
        let running = asking();
        wait_blocked_by(&p, pid, &running, "the call").await;
        let swap = "UPDATE review.path_owners SET owner_ids = array_replace(owner_ids, $2, $3) WHERE repository = $1";
        sqlx::query(swap)
            .bind(&repository)
            .bind(&bob)
            .bind(&late)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let moved = tokio::time::timeout(PATIENCE, running).await.unwrap().unwrap();
        assert_err(moved, Status::Conflict, REQUEST_MOVED, "an owner nobody asked about");
        assert!(reviewers(&f, &scene, &mr.id).await.is_empty());
        sqlx::query(swap)
            .bind(&repository)
            .bind(&late)
            .bind(&bob)
            .execute(&p)
            .await
            .unwrap();

        // An approval: it stays, and its rule needs nobody. Bob's account goes at the same time.
        let (mut tx, pid) = blocker().await;
        f.svc.store.lock_users_tx(&mut tx, &[&bob]).await.unwrap();
        f.svc.store.plant_purged_user_tx(&mut tx, &bob).await.unwrap();
        let running = asking();
        wait_blocked_by(&p, pid, &running, "the call").await;
        let verdict = ReviewerVerdict {
            merge_request_id: &mr.id,
            user_id: &ann,
            handle: "Ann#0001",
            state: REVIEWER_APPROVED,
            head: "",
            verdict_comment: "",
        };
        f.svc
            .store
            .set_reviewer_state_tx(&mut tx, &verdict)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        let asked = tokio::time::timeout(PATIENCE, running).await.unwrap().unwrap().unwrap();
        assert_eq!(asked, answer(&[], &[("Bob#0002", NOT_ASKED_NO_RIGHT)]));
        assert_eq!(
            reviewers(&f, &scene, &mr.id).await,
            listed(&[("Ann#0001", REVIEWER_APPROVED)])
        );
    })
    .await;
}
