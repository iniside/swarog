//! `list`: paging, state, author and reviewer filters, counts and the cross-repository list.

use super::*;
use reviewapi::{STATE_CLOSED, STATE_DRAFT};

#[tokio::test]
async fn list_pages_newest_first_and_filters_by_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mut made = Vec::new();
        for _ in 0..3 {
            made.push(
                create_plain(&f, &author, &repository, &lore_id(), &target)
                    .await
                    .unwrap(),
            );
        }
        let who = Identity::user(&author);
        let first = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                2,
                false,
            )
            .await
            .unwrap();
        assert_eq!(first.items, vec![made[2].clone(), made[1].clone()]);
        assert!(!first.next_cursor.is_empty());
        let second = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                first.next_cursor,
                2,
                false,
            )
            .await
            .unwrap();
        assert_eq!(second.items, vec![made[0].clone()]);
        assert!(second.next_cursor.is_empty());

        sqlx::query("UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid")
            .bind(&made[1].id)
            .execute(&p)
            .await
            .unwrap();
        let open = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                "open".into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            open.items.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            vec![made[2].id.clone(), made[0].id.clone()]
        );
        let closed = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                "closed".into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
            .unwrap();
        assert_eq!(closed.items.len(), 1);
        assert_eq!(closed.items[0].id, made[1].id);
        let merged = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                "merged".into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
            .unwrap();
        assert!(merged.items.is_empty());
        let bad = f
            .svc
            .list(
                who.clone(),
                repository.clone(),
                "drafts".into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
        let bad = f
            .svc
            .list(
                who,
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                "!!".into(),
                0,
                false,
            )
            .await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
    })
    .await;
}

/// The arguments of one `list` call; empty strings ask for no filter.
#[derive(Default)]
struct Ask<'a> {
    repository: &'a str,
    state: &'a str,
    author: &'a str,
    reviewer: &'a str,
    cursor: String,
    limit: i64,
}

async fn list_as(f: &Fixture, caller: &str, ask: Ask<'_>) -> Result<MergeRequestPage, Error> {
    f.svc
        .list(
            Identity::user(caller),
            ask.repository.to_string(),
            ask.state.to_string(),
            ask.author.to_string(),
            ask.reviewer.to_string(),
            ask.cursor,
            ask.limit,
            false,
        )
        .await
}

fn ids_of(page: &MergeRequestPage) -> Vec<String> {
    page.items.iter().map(|m| m.id.clone()).collect()
}

fn counts(open: i64, merged: i64, closed: i64) -> StateCounts {
    StateCounts {
        open,
        merged,
        closed,
        draft: 0,
    }
}

#[tokio::test]
async fn the_draft_state_lists_and_counts_open_drafts_apart_from_open() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let first_draft = create_with(&f, &author, &repository, &target, 1, &[]).await;
        let ready = create_with(&f, &author, &repository, &target, 0, &[]).await;
        let second_draft = create_with(&f, &author, &repository, &target, 1, &[]).await;
        let closed_draft = create_with(&f, &author, &repository, &target, 1, &[]).await;
        set_state(&p, &closed_draft.id, "closed").await;
        let r = repository.as_str();
        let want = StateCounts {
            open: 1,
            merged: 0,
            closed: 1,
            draft: 2,
        };

        let drafts = list_as(
            &f,
            &author,
            Ask {
                repository: r,
                state: STATE_DRAFT,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&drafts), vec![second_draft.id.clone(), first_draft.id.clone()]);
        assert_eq!(drafts.counts, want);
        let open = list_as(
            &f,
            &author,
            Ask {
                repository: r,
                state: STATE_OPEN,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&open), vec![ready.id.clone()]);
        assert_eq!(open.counts, want);
        let closed = list_as(
            &f,
            &author,
            Ask {
                repository: r,
                state: STATE_CLOSED,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&closed), vec![closed_draft.id.clone()]);
        let every = list_as(
            &f,
            &author,
            Ask {
                repository: r,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(every.items.len(), 4);
        let across = list_as(
            &f,
            &author,
            Ask {
                state: STATE_DRAFT,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&across), vec![second_draft.id.clone(), first_draft.id.clone()]);

        // The repository badge still counts every open merge request, drafts included.
        let badge = f
            .svc
            .open_counts(Identity::user(&author), vec![repository.clone()])
            .await
            .unwrap();
        assert_eq!(badge.iter().map(|c| c.open).collect::<Vec<_>>(), vec![3]);
    })
    .await;
}

#[tokio::test]
async fn the_cross_list_shows_and_counts_only_readable_repositories() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, c, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let (author, reader, outsider) = (user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![a.clone(), b.clone(), c.clone()], async move {
        for repository in [&a, &b, &c] {
            f.authz.grant_write(&author, repository);
        }
        f.authz.grant_read(&reader, &a);
        f.authz.grant_read(&reader, &b);
        f.directory.insert(&author, "Ann#0001");
        let in_a = create_with(&f, &author, &a, &target, 0, &[]).await;
        let in_c = create_with(&f, &author, &c, &target, 0, &[]).await;
        let in_b = create_with(&f, &author, &b, &target, 0, &[]).await;
        let closed_in_c = create_with(&f, &author, &c, &target, 0, &[]).await;
        set_state(&p, &closed_in_c.id, "closed").await;

        // The reader's two repositories come one per authz page; c is in neither the rows nor the counts.
        let page = list_as(&f, &reader, Ask::default()).await.unwrap();
        assert_eq!(ids_of(&page), vec![in_b.id.clone(), in_a.id.clone()]);
        assert_eq!(page.counts, counts(2, 0, 0));
        let by_author = list_as(
            &f,
            &reader,
            Ask {
                author: &author,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&by_author), vec![in_b.id.clone(), in_a.id.clone()]);
        assert_eq!(by_author.counts, counts(2, 0, 0));
        let closed = list_as(
            &f,
            &reader,
            Ask {
                state: "closed",
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert!(closed.items.is_empty());
        assert_eq!(closed.counts, counts(2, 0, 0));
        assert_err(
            list_as(
                &f,
                &reader,
                Ask {
                    repository: &c,
                    ..Ask::default()
                },
            )
            .await,
            Status::NotFound,
            NO_REPOSITORY,
            "c",
        );

        // A caller who reads no repository gets an empty page and zero counts.
        assert_eq!(
            list_as(&f, &outsider, Ask::default()).await.unwrap(),
            MergeRequestPage::default()
        );

        // A global read sees every repository.
        f.authz.grant_global_read(&outsider);
        let all = list_as(
            &f,
            &outsider,
            Ask {
                author: &author,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            ids_of(&all),
            vec![
                closed_in_c.id.clone(),
                in_b.id.clone(),
                in_c.id.clone(),
                in_a.id.clone()
            ]
        );
        assert_eq!(all.counts, counts(3, 0, 1));
    })
    .await;
}

#[tokio::test]
async fn list_filters_by_author_and_reviewer_and_counts_ignore_only_the_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (ann, zed, rex, max) = (user(), user(), user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for (who, handle) in [
            (&ann, "Ann#0001"),
            (&rex, "Rex#0002"),
            (&max, "Max#0003"),
            (&zed, "Zed#0004"),
        ] {
            f.authz.grant_write(who, &repository);
            f.directory.insert(who, handle);
        }
        let mr1 = create_with(&f, &ann, &repository, &target, 0, &["Rex#0002"]).await;
        let mr2 = create_with(&f, &ann, &repository, &target, 0, &[]).await;
        let mr3 = create_with(&f, &zed, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;
        let mr4 = create_with(&f, &zed, &repository, &target, 0, &["Max#0003"]).await;
        set_state(&p, &mr2.id, "closed").await;
        set_state(&p, &mr4.id, "merged").await;
        // A reviewer who already answered still counts as a reviewer.
        sqlx::query(
            "UPDATE review.reviewers SET state = 'approved' WHERE merge_request_id = $1::uuid AND user_id = $2",
        )
        .bind(&mr1.id)
        .bind(&rex)
        .execute(&p)
        .await
        .unwrap();
        let r = repository.as_str();
        let by_ann = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                author: &ann,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&by_ann), vec![mr2.id.clone(), mr1.id.clone()]);
        assert_eq!(by_ann.counts, counts(1, 0, 1));
        let open_by_ann = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                state: "open",
                author: &ann,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&open_by_ann), vec![mr1.id.clone()]);
        assert_eq!(open_by_ann.counts, counts(1, 0, 1));
        let for_rex = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                reviewer: &rex,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&for_rex), vec![mr3.id.clone(), mr1.id.clone()]);
        assert_eq!(for_rex.counts, counts(2, 0, 0));
        let merged_for_max = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                state: "merged",
                reviewer: &max,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&merged_for_max), vec![mr4.id.clone()]);
        assert_eq!(merged_for_max.counts, counts(1, 1, 0));
        let both = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                author: &zed,
                reviewer: &rex,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&both), vec![mr3.id.clone()]);
        assert_eq!(both.counts, counts(1, 0, 0));
        let everything = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(everything.counts, counts(2, 1, 1));
        // Across the repositories the reviewer reads, the same filter.
        let mine = list_as(
            &f,
            &rex,
            Ask {
                reviewer: &rex,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(ids_of(&mine), vec![mr3.id.clone(), mr1.id.clone()]);
        assert_eq!(mine.counts, counts(2, 0, 0));
        let nobody = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                author: &user(),
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(nobody, MergeRequestPage::default());

        let long = "a".repeat(MAX_ID_BYTES + 1);
        let over = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                author: &long,
                ..Ask::default()
            },
        )
        .await;
        assert_err(over, Status::Invalid, &id_over_cap("author_id"), "author over cap");
        let over = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                reviewer: &long,
                ..Ask::default()
            },
        )
        .await;
        assert_err(over, Status::Invalid, &id_over_cap("reviewer_id"), "reviewer over cap");
        let nul = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                reviewer: "a\0b",
                ..Ask::default()
            },
        )
        .await;
        assert_err(nul, Status::Invalid, "NUL", "reviewer with a NUL");
        let at_cap = "a".repeat(MAX_ID_BYTES);
        let at_cap = list_as(
            &f,
            &ann,
            Ask {
                repository: r,
                author: &at_cap,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert!(at_cap.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_cross_list_pages_by_keyset_across_repositories() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    with_cleanup(&pool, vec![a.clone(), b.clone()], async move {
        f.authz.grant_write(&author, &a);
        f.authz.grant_write(&author, &b);
        f.directory.insert(&author, "Ann#0001");
        let mut made = Vec::new();
        for repository in [&a, &b, &a, &b, &a] {
            made.push(create_with(&f, &author, repository, &target, 0, &[]).await.id);
        }
        let mut seen = Vec::new();
        let mut cursor = String::new();
        let mut pages = 0;
        loop {
            let page = list_as(
                &f,
                &author,
                Ask {
                    cursor,
                    limit: 2,
                    ..Ask::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(page.counts, counts(5, 0, 0));
            seen.extend(ids_of(&page));
            pages += 1;
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        made.reverse();
        assert_eq!(seen, made);
        assert_eq!(pages, 3);
    })
    .await;
}

/// Every page of `list_as` with `limit` 1, in order.
async fn page_one_by_one(f: &Fixture, caller: &str, repository: &str, state: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = list_as(
            f,
            caller,
            Ask {
                repository,
                state,
                cursor,
                limit: 1,
                ..Ask::default()
            },
        )
        .await
        .unwrap();
        assert!(page.items.len() <= 1);
        seen.extend(ids_of(&page));
        assert!(seen.len() <= 8, "the cursor never ends: {seen:?}");
        if page.next_cursor.is_empty() {
            return seen;
        }
        cursor = page.next_cursor;
    }
}

#[tokio::test]
async fn a_state_filter_pages_by_cursor_without_skipping_or_repeating() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, target) = (lore_id(), lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![a.clone(), b.clone()], async move {
        f.authz.grant_write(&author, &a);
        f.authz.grant_write(&author, &b);
        f.directory.insert(&author, "Ann#0001");
        let (mut open, mut closed) = (Vec::new(), Vec::new());
        for (repository, state) in [
            (&a, "open"),
            (&a, "closed"),
            (&b, "open"),
            (&a, "open"),
            (&b, "closed"),
            (&a, "open"),
        ] {
            let made = create_with(&f, &author, repository, &target, 0, &[]).await.id;
            if state == "closed" {
                set_state(&p, &made, "closed").await;
                closed.push(made);
            } else {
                open.push((made, repository.clone()));
            }
        }
        open.reverse();
        let open_in_a: Vec<String> = open.iter().filter(|(_, r)| *r == a).map(|(id, _)| id.clone()).collect();
        let open_anywhere: Vec<String> = open.iter().map(|(id, _)| id.clone()).collect();

        let in_a = page_one_by_one(&f, &author, &a, "open").await;
        assert_eq!(in_a, open_in_a);
        let across = page_one_by_one(&f, &author, "", "open").await;
        assert_eq!(across, open_anywhere);
        assert!(closed.iter().all(|id| !in_a.contains(id) && !across.contains(id)));
    })
    .await;
}

#[tokio::test]
async fn an_authz_page_repeating_its_cursor_is_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    f.authz.set_mode(AuthzMode::RepeatsCursor);
    let listed = list_as(&f, &user(), Ask::default()).await;
    assert_err(
        listed,
        Status::Unavailable,
        "authz: a resources page repeated its cursor",
        "a repeated cursor",
    );
}
