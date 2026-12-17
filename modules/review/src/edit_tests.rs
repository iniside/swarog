//! `edit`: the author changes an open merge request's title and description.

use super::*;

async fn edit_as(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    title: &str,
    description: &str,
) -> Result<MergeRequest, Error> {
    f.svc
        .edit(
            Identity::user(caller),
            merge_request_id.to_string(),
            title.to_string(),
            description.to_string(),
        )
        .await
}

#[tokio::test]
async fn the_author_edits_title_and_description_and_one_updated_names_the_change() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, named) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&named, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&named, "Max#0003");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Max#0003"]).await;

        let edited = edit_as(&f, &author, &mr.id, "A better title", "Why it matters")
            .await
            .unwrap();
        assert_eq!(
            (edited.title.as_str(), edited.description.as_str()),
            ("A better title", "Why it matters")
        );
        assert_ne!(edited.updated_at, mr.updated_at, "an edit stamps updated_at");
        assert_eq!(
            f.svc.store.merge_request(&mr.id).await.unwrap(),
            Some(edited.clone()),
            "the answer is the stored row"
        );
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1, "an edit emits one review.updated");
        assert_eq!(events[0]["change"], "edited");
        assert_eq!(events[0]["title"], "A better title");
        assert_eq!(
            events[0]["description"], "Why it matters",
            "an edit's Updated carries the new description"
        );
        assert_eq!(events[0]["actor_id"], author.as_str());
        assert_eq!(events[0]["actor_handle"], "Ann#0001");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![named.clone()]);
        assert!(strings(&events[0]["added_reviewer_ids"]).is_empty());

        let description_only = edit_as(&f, &author, &mr.id, "A better title", "").await.unwrap();
        assert_eq!(description_only.description, "", "the description alone changes");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[1]["description"], "",
            "the emptied description rides the second Updated"
        );
    })
    .await;
}

#[tokio::test]
async fn an_edit_with_the_stored_text_writes_and_emits_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;
        comment_on(&f, &author, &mr.id, "a thread", "").await.unwrap();
        let stored = f.svc.store.merge_request(&mr.id).await.unwrap().unwrap();

        let same = edit_as(&f, &author, &mr.id, &mr.title, &mr.description).await.unwrap();
        assert_eq!(same, stored, "a no-op answers the stored row, comment count included");
        assert_eq!(
            f.svc.store.merge_request(&mr.id).await.unwrap(),
            Some(stored),
            "a no-op keeps updated_at"
        );
        assert!(
            events_of(&p, "review.updated", &mr.id).await.is_empty(),
            "a no-op emits nothing"
        );
    })
    .await;
}

#[tokio::test]
async fn edit_refuses_a_stranger_bad_text_and_a_closed_or_merged_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, outsider) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;

        let stranger = edit_as(&f, &reader, &mr.id, "Hijacked", "").await;
        assert_err(
            stranger,
            Status::Forbidden,
            NOT_AUTHOR,
            "a reader who is not the author",
        );
        let unreadable = edit_as(&f, &outsider, &mr.id, "Hijacked", "").await;
        assert_err(
            unreadable,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "no read on the repository",
        );
        let over = "t".repeat(reviewapi::MAX_TITLE_BYTES + 1);
        for (title, description, what) in [
            ("", "", "an empty title"),
            (over.as_str(), "", "a title over the cap"),
            ("a\0title", "", "a title holding a NUL"),
            ("Fine", "a\0description", "a description holding a NUL"),
        ] {
            assert_eq!(
                edit_as(&f, &author, &mr.id, title, description)
                    .await
                    .unwrap_err()
                    .status,
                Status::Invalid,
                "{what}"
            );
        }
        let long = "d".repeat(reviewapi::MAX_DESCRIPTION_BYTES + 1);
        assert_eq!(
            edit_as(&f, &author, &mr.id, "Fine", &long).await.unwrap_err().status,
            Status::Invalid
        );
        assert_eq!(
            f.svc.store.merge_request(&mr.id).await.unwrap(),
            Some(mr.clone()),
            "a refused edit writes nothing"
        );

        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            let refused = edit_as(&f, &author, &mr.id, "Too late", "").await;
            assert_err(refused, Status::Conflict, NOT_OPEN, state);
        }
        let stored = f.svc.store.merge_request(&mr.id).await.unwrap().unwrap();
        assert_eq!(
            (stored.title, stored.description),
            (mr.title.clone(), mr.description.clone()),
            "a refused edit writes nothing"
        );
        assert!(
            events_of(&p, "review.updated", &mr.id).await.is_empty(),
            "a refused edit emits nothing"
        );
    })
    .await;
}

#[tokio::test]
async fn a_draft_is_edited_and_its_updated_says_draft() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_with(&f, &author, &repository, &target, 1, &[]).await;

        let edited = edit_as(&f, &author, &mr.id, "Still a draft", "").await.unwrap();
        assert_eq!(
            (edited.title.as_str(), edited.draft),
            ("Still a draft", 1),
            "an edit keeps the draft flag"
        );
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1, "a draft's edit emits one review.updated");
        assert_eq!(events[0]["change"], "edited");
        assert_eq!(events[0]["draft"], 1);
    })
    .await;
}

#[tokio::test]
async fn the_stored_text_is_refused_to_a_non_author_and_on_a_closed_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 0, &[]).await;

        let stranger = edit_as(&f, &reader, &mr.id, &mr.title, &mr.description).await;
        assert_err(
            stranger,
            Status::Forbidden,
            NOT_AUTHOR,
            "a reader sending the stored text",
        );
        set_state(&p, &mr.id, "closed").await;
        let closed = edit_as(&f, &author, &mr.id, &mr.title, &mr.description).await;
        assert_err(
            closed,
            Status::Conflict,
            NOT_OPEN,
            "the author sending the stored text to a closed request",
        );
    })
    .await;
}

#[test]
fn the_conformance_edit_probe_refuses_a_nul_title_before_the_read() {
    assert!(crate::conformance::conformance_edit_title_nul_rejected());
    assert!(
        crate::conformance::conformance_edit_title_rejected(0),
        "an empty title is Invalid before the read"
    );
    let clean = "con_formance".len();
    assert!(
        !crate::conformance::conformance_edit_title_rejected(clean),
        "a clean title of that length fails on the read"
    );
}
