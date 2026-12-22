//! Draft comments: `save_draft`, `delete_draft`, `drafts`, and that nobody but their author learns of one.

use reviewapi::{DraftComment, MAX_DRAFT_COMMENTS};
use serde_json::{json, Value};

use super::purge::{reader, repository_changed, sweep, user_deleted, with_purge_cleanup};
use super::*;
use crate::checks::{DRAFTS_FULL, NO_DRAFT};
use crate::purge::MRS_PER_FIRE;

/// What a draft says and where; the default is a word on the whole merge request.
#[derive(Clone)]
pub(super) struct Said {
    pub(super) body: String,
    pub(super) file: String,
    pub(super) line: i64,
    pub(super) side: String,
    pub(super) revision: String,
    pub(super) thread_root: String,
}

impl Default for Said {
    fn default() -> Said {
        Said {
            body: "a draft".into(),
            file: String::new(),
            line: 0,
            side: String::new(),
            revision: String::new(),
            thread_root: String::new(),
        }
    }
}

pub(super) fn on_line(body: &str) -> Said {
    Said {
        body: body.into(),
        file: "src/a.rs".into(),
        line: 3,
        side: "old".into(),
        revision: rev('d'),
        ..Said::default()
    }
}

/// Saves a new draft, or edits `draft_id`.
pub(super) async fn save(f: &Fixture, who: &str, mr: &str, draft_id: &str, said: Said) -> Result<DraftComment, Error> {
    f.svc
        .save_draft(
            Identity::user(who),
            mr.into(),
            draft_id.into(),
            said.body,
            said.file,
            said.line,
            said.side,
            said.revision,
            said.thread_root,
        )
        .await
}

async fn send(f: &Fixture, who: &str, mr: &str, said: Said) -> Result<ReviewComment, Error> {
    f.svc
        .comment(
            Identity::user(who),
            mr.into(),
            said.body,
            said.file,
            said.line,
            said.side,
            said.revision,
            said.thread_root,
            String::new(),
            String::new(),
        )
        .await
}

async fn delete(f: &Fixture, who: &str, mr: &str, draft_id: &str) -> Result<(), Error> {
    f.svc
        .delete_draft(Identity::user(who), mr.into(), draft_id.into())
        .await
}

pub(super) async fn own(f: &Fixture, who: &str, mr: &str) -> Vec<DraftComment> {
    f.svc.drafts(Identity::user(who), mr.into()).await.unwrap()
}

fn bodies(drafts: &[DraftComment]) -> Vec<&str> {
    drafts.iter().map(|d| d.body.as_str()).collect()
}

pub(super) async fn stored(pool: &PgPool, mr: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.draft_comments WHERE merge_request_id = $1::uuid")
        .bind(mr)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `n` drafts of `who` written past the op.
pub(super) async fn fill(pool: &PgPool, who: &str, mr: &str, n: usize) {
    sqlx::query(
        "INSERT INTO review.draft_comments (id, merge_request_id, author_id, body, file, line, side, revision) \
         SELECT gen_random_uuid(), $1::uuid, $2, 'filler', '', 0, '', '' FROM generate_series(1, $3)",
    )
    .bind(mr)
    .bind(who)
    .bind(n as i32)
    .execute(pool)
    .await
    .unwrap();
}

/// The merge request's whole stored row and how many events and webhook dispatches name it or its repository.
async fn traces(pool: &PgPool, mr: &MergeRequest) -> (String, i64) {
    let row = sqlx::query_scalar("SELECT to_jsonb(m)::text FROM review.merge_requests m WHERE id = $1::uuid")
        .bind(&mr.id)
        .fetch_one(pool)
        .await
        .unwrap();
    let events = sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.events WHERE payload->>'merge_request_id' = $1 \
           OR (topic = 'webhooks.dispatch_requested' AND payload->>'resource' = $2)",
    )
    .bind(&mr.id)
    .bind(&mr.repository)
    .fetch_one(pool)
    .await
    .unwrap();
    (row, events)
}

/// Every read `who` has of the merge request but `drafts`.
async fn reads(f: &Fixture, who: &str, mr: &MergeRequest) -> Value {
    let (me, none) = (Identity::user(who), String::new);
    let get = f.svc.get(me.clone(), mr.id.clone(), none(), 0).await.unwrap();
    let list = f
        .svc
        .list(
            me.clone(),
            mr.repository.clone(),
            none(),
            none(),
            none(),
            none(),
            0,
            true,
        )
        .await
        .unwrap();
    let counts = f
        .svc
        .open_counts(me.clone(), vec![mr.repository.clone()])
        .await
        .unwrap();
    let timeline = f.svc.timeline(me.clone(), mr.id.clone(), none(), 0).await.unwrap();
    let activity = f.svc.activity(me.clone(), none(), 0).await.unwrap();
    let viewed = f.svc.viewed_files(me.clone(), mr.id.clone(), none(), 0).await.unwrap();
    let on_revision = f
        .svc
        .revision_comments(me, mr.repository.clone(), rev('d'), none(), 0)
        .await
        .unwrap();
    json!([get, list, counts, timeline, activity, viewed, on_revision])
}

async fn public_reads(f: &Fixture, mr: &MergeRequest) -> Value {
    let none = String::new;
    json!([
        f.svc.public_get(mr.id.clone(), none(), 0).await.unwrap(),
        f.svc
            .public_list(mr.repository.clone(), none(), none(), 0)
            .await
            .unwrap(),
        f.svc.public_timeline(mr.id.clone(), none(), 0).await.unwrap(),
    ])
}

#[tokio::test]
async fn a_draft_shows_in_its_authors_drafts_and_nowhere_else() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let gus = reader(&f, &repository, "Gus#0003");
        let admin = reader(&f, &repository, "Ada#0004");
        f.authz.grant_action(&admin, Some(&repository), "admin");
        f.lore.repositories.lock().unwrap().push(repository.clone());
        f.lore.public.lock().unwrap().push(repository.clone());
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &["Rex#0002", "Gus#0003"]).await;
        let root = comment_on(&f, &gus, &mr.id, "a thread", "").await.unwrap();

        let viewers = [&author, &rex, &gus, &admin];
        let mut before = Vec::new();
        for who in viewers {
            before.push(reads(&f, who, &mr).await);
        }
        let (public, untouched) = (public_reads(&f, &mr).await, traces(&p, &mr).await);

        let line = save(&f, &rex, &mr.id, "", on_line("ask @Ann#0001")).await.unwrap();
        let reply = Said {
            thread_root: root.id.clone(),
            ..Said::default()
        };
        let reply = save(&f, &rex, &mr.id, "", reply).await.unwrap();
        let line = save(&f, &rex, &mr.id, &line.id, on_line("tell @Ann#0001"))
            .await
            .unwrap();
        assert_eq!(own(&f, &rex, &mr.id).await, vec![line.clone(), reply.clone()]);
        assert_eq!(
            (line.file.as_str(), line.line, line.side.as_str(), &line.revision),
            ("src/a.rs", 3, "old", &rev('d'))
        );
        assert_eq!(reply.thread_root, root.id);

        for (who, before) in viewers.into_iter().zip(&before) {
            assert_eq!(&reads(&f, who, &mr).await, before);
        }
        for who in [&author, &gus, &admin] {
            assert!(own(&f, who, &mr.id).await.is_empty(), "another user's drafts");
        }
        assert_eq!(public_reads(&f, &mr).await, public);
        delete(&f, &rex, &mr.id, &reply.id).await.unwrap();
        assert_eq!(own(&f, &rex, &mr.id).await, vec![line]);
        assert_eq!(
            traces(&p, &mr).await,
            untouched,
            "no event, and the request's row is as it was"
        );
    })
    .await;
}

/// Another user's draft answers exactly what an id of nothing does.
#[tokio::test]
async fn a_strangers_draft_id_is_like_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let admin = reader(&f, &repository, "Ada#0004");
        f.authz.grant_action(&admin, Some(&repository), "admin");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let other = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let draft = save(&f, &rex, &mr.id, "", on_line("mine")).await.unwrap();

        let cases = [
            (&author, &mr.id, draft.id.as_str(), "the request's author"),
            (&admin, &mr.id, &draft.id, "an admin"),
            (&rex, &other.id, &draft.id, "its author on another request"),
            (&rex, &mr.id, ID, "an id of nothing"),
            (&rex, &mr.id, "nonsense", "no id at all"),
        ];
        for (who, on, id, what) in cases {
            for refused in [
                save(&f, who, on, id, on_line("taken")).await.map(|_| ()),
                delete(&f, who, on, id).await,
            ] {
                let e = refused.expect_err(what);
                assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, NO_DRAFT), "{what}");
            }
        }
        let long = "a".repeat(MAX_ID_BYTES + 1);
        let refused = delete(&f, &rex, &mr.id, &long).await;
        assert_err(refused, Status::Invalid, &id_over_cap("draft_id"), "an id over the cap");

        for (who, root) in [(&rex, draft.id.as_str()), (&author, &draft.id), (&author, ID)] {
            let reply = Said {
                thread_root: root.into(),
                ..Said::default()
            };
            for refused in [
                save(&f, who, &mr.id, "", reply.clone()).await.map(|_| ()),
                send(&f, who, &mr.id, reply).await.map(|_| ()),
            ] {
                let e = refused.expect_err("a draft is no thread");
                assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, NO_THREAD));
            }
        }
        assert_eq!(own(&f, &rex, &mr.id).await, vec![draft]);

        let outsider = user();
        for refused in [
            save(&f, &outsider, &mr.id, "", Said::default()).await.map(|_| ()),
            delete(&f, &outsider, &mr.id, ID).await,
            f.svc.drafts(Identity::user(&outsider), mr.id.clone()).await.map(|_| ()),
        ] {
            assert_err(refused, Status::NotFound, NO_MERGE_REQUEST, "no read on the repository");
        }
    })
    .await;
}

#[tokio::test]
async fn an_edit_replaces_only_the_body_and_keeps_the_order() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let first = save(&f, &author, &mr.id, "", on_line("first")).await.unwrap();
        save(&f, &author, &mr.id, "", on_line("second")).await.unwrap();

        // An anchor a new draft would be refused for.
        let moved = Said {
            body: "reworded".into(),
            file: "f".repeat(MAX_FILE_BYTES + 1),
            line: -1,
            side: "both".into(),
            revision: "zz".into(),
            thread_root: "nonsense".into(),
        };
        let edited = save(&f, &author, &mr.id, &first.id, moved).await.unwrap();
        let expected = DraftComment {
            body: "reworded".into(),
            ..first.clone()
        };
        assert_eq!(edited, expected);
        for body in [String::new(), "b".repeat(MAX_BODY_BYTES + 1), "a\0b".into()] {
            let said = Said {
                body,
                ..Said::default()
            };
            let refused = save(&f, &author, &mr.id, &first.id, said).await;
            assert_err(refused, Status::Invalid, "body", "a bad body");
        }
        assert_eq!(bodies(&own(&f, &author, &mr.id).await), ["reworded", "second"]);
    })
    .await;
}

/// Each refusal of `comment`, with the same answer.
#[tokio::test]
async fn a_draft_is_refused_for_what_a_comment_is() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let other = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let root = comment_on(&f, &author, &mr.id, "a thread", "").await.unwrap().id;
        let reply = comment_on(&f, &author, &mr.id, "a reply", &root).await.unwrap().id;
        let foreign = comment_on(&f, &author, &other.id, "elsewhere", "").await.unwrap().id;
        let before = comment_count(&p, &mr.id).await;

        let with = |change: fn(&mut Said)| {
            let mut said = on_line("x");
            change(&mut said);
            said
        };
        let answering = |root: &str| Said {
            thread_root: root.into(),
            ..Said::default()
        };
        let cases = [
            ("an empty body", with(|s| s.body.clear())),
            ("a body over the cap", with(|s| s.body = "b".repeat(MAX_BODY_BYTES + 1))),
            ("a NUL in the body", with(|s| s.body = "a\0b".into())),
            ("a file over the cap", with(|s| s.file = "f".repeat(MAX_FILE_BYTES + 1))),
            ("a NUL in the file", with(|s| s.file = "a\0b".into())),
            ("a negative line", with(|s| s.line = -1)),
            ("a line without a file", with(|s| s.file.clear())),
            ("a line without a side", with(|s| s.side.clear())),
            ("an unknown side", with(|s| s.side = "both".into())),
            ("a side without a line", with(|s| s.line = 0)),
            ("a short revision", with(|s| s.revision = "c".repeat(REVISION_LEN - 1))),
            ("an uppercase revision", with(|s| s.revision = "C".repeat(REVISION_LEN))),
            ("a root over the cap", answering(&"a".repeat(MAX_ID_BYTES + 1))),
            ("a root that is no id", answering("nonsense")),
            ("a root of nothing", answering(ID)),
            ("a reply as the root", answering(&reply)),
            ("another request's root", answering(&foreign)),
        ];
        for (what, said) in cases {
            let sent = send(&f, &author, &mr.id, said.clone()).await.expect_err(what);
            let saved = save(&f, &author, &mr.id, "", said).await.expect_err(what);
            assert_eq!(sent.status, Status::Invalid, "{what}");
            assert_eq!((saved.status, saved.msg), (sent.status, sent.msg), "{what}");
        }
        assert_eq!((stored(&p, &mr.id).await, comment_count(&p, &mr.id).await), (0, before));

        let at_cap = Said {
            body: "b".repeat(MAX_BODY_BYTES),
            file: "f".repeat(MAX_FILE_BYTES),
            ..on_line("")
        };
        save(&f, &author, &mr.id, "", at_cap)
            .await
            .expect("every field at its cap");
        f.authz.set_mode(AuthzMode::Down);
        let refused = save(&f, &author, &mr.id, "", Said::default()).await;
        assert_eq!(refused.unwrap_err().status, Status::Unavailable);
    })
    .await;
}

#[tokio::test]
async fn a_closed_or_merged_request_only_lists_and_deletes_drafts() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        for state in ["closed", "merged"] {
            let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
            let root = comment_on(&f, &author, &mr.id, "a thread", "").await.unwrap().id;
            let draft = save(&f, &author, &mr.id, "", Said::default()).await.unwrap();
            set_state(&p, &mr.id, state).await;
            let reply = Said {
                thread_root: root,
                ..Said::default()
            };
            for (id, said) in [("", Said::default()), ("", reply), (draft.id.as_str(), on_line("late"))] {
                let refused = save(&f, &author, &mr.id, id, said).await;
                assert_err(refused, Status::Conflict, NOT_OPEN, state);
            }
            assert_eq!(own(&f, &author, &mr.id).await, vec![draft.clone()], "{state}");
            delete(&f, &author, &mr.id, &draft.id).await.unwrap();
            assert!(own(&f, &author, &mr.id).await.is_empty(), "{state}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_draft_past_the_cap_is_a_conflict_also_when_two_are_saved_at_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let other = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        fill(&p, &rex, &mr.id, MAX_DRAFT_COMMENTS - 1).await;

        let (one, two) = tokio::join!(
            save(&f, &rex, &mr.id, "", Said::default()),
            save(&f, &rex, &mr.id, "", Said::default())
        );
        let (saved, refused) = if one.is_ok() { (one, two) } else { (two, one) };
        let last = saved.expect("the last one that fits");
        assert_err(refused, Status::Conflict, DRAFTS_FULL, "one over the cap");
        assert_eq!(own(&f, &rex, &mr.id).await.len(), MAX_DRAFT_COMMENTS);

        save(&f, &rex, &mr.id, &last.id, on_line("an edit at the cap"))
            .await
            .unwrap();
        save(&f, &author, &mr.id, "", Said::default())
            .await
            .expect("the cap is per user");
        save(&f, &rex, &other.id, "", Said::default())
            .await
            .expect("and per merge request");
        delete(&f, &rex, &mr.id, &last.id).await.unwrap();
        save(&f, &rex, &mr.id, "", Said::default())
            .await
            .expect("a deleted one makes room");
    })
    .await;
}

#[tokio::test]
async fn a_user_purge_deletes_their_drafts_and_refuses_new_ones() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_read(&gone, &repository);
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        // A reader with drafts and no comment, review or timeline row of theirs.
        for body in ["one", "two"] {
            save(&f, &gone, &mr.id, "", on_line(body)).await.unwrap();
        }
        let kept = save(&f, &author, &mr.id, "", Said::default()).await.unwrap();

        user_deleted(&f, &p, &gone).await;
        let refused = save(&f, &gone, &mr.id, "", Said::default()).await;
        assert_err(refused, Status::NotFound, NO_MERGE_REQUEST, "a purged writer");
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(stored(&p, &mr.id).await, 1);
        assert_eq!(own(&f, &author, &mr.id).await, vec![kept]);
    })
    .await;
}

#[tokio::test]
async fn an_unregister_deletes_the_repositorys_drafts() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, live) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone(), live.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_write(&author, &live);
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let other = create_with(&f, &author, &live, &lore_id(), 0, &[]).await;
        let root = comment_on(&f, &author, &mr.id, "a thread", "").await.unwrap().id;
        let reply = Said {
            thread_root: root,
            ..Said::default()
        };
        save(&f, &author, &mr.id, "", reply).await.unwrap();
        save(&f, &author, &other.id, "", Said::default()).await.unwrap();

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        let refused = save(&f, &author, &mr.id, "", Said::default()).await;
        assert_err(
            refused,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "a repository being removed",
        );
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!((stored(&p, &mr.id).await, stored(&p, &other.id).await), (0, 1));
    })
    .await;
}
